#![windows_subsystem = "windows"]

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Key, Label, Layout, Rect, RichText, Sense, Stroke, TextEdit,
    UiBuilder, Vec2, ViewportCommand, pos2, vec2,
};
use searchmate_core::tray::{self, TrayCommand};
use searchmate_core::{Hit, IndexHandle, actions::Action, file_badge, glass, hotkey, icon, metrics, search};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const HOTKEY: &str = "alt+shift+Space";
const MAX_RESULTS: usize = 100;
const WIDTH: f32 = 600.0;
const ROW_H: f32 = 40.0;
const BAR_H: f32 = 52.0;
const LIST_PAD: f32 = 6.0;

struct App {
    index: IndexHandle,
    query: String,
    hits: Vec<Hit>,
    selected: usize,
    scroll_to_selected: bool,
    status: Arc<Mutex<String>>,
    toggle: Arc<AtomicBool>,
    open_request: Arc<AtomicBool>,
    rebuild_request: Arc<AtomicBool>,
    logo: egui::TextureHandle,
    visible: bool,
    had_focus: bool,
    focus_input: bool,
    frames: u32,
    demo_done: bool,
    last_height: f32,
    _hotkey: Option<hotkey::Hotkey>,
    _tray: Option<tray::Tray>,
}

fn start_indexing(index: &IndexHandle, status: &Arc<Mutex<String>>, ctx: &egui::Context) {
    *status.lock().unwrap() = "Indexing…".to_string();
    let (s, c) = (status.clone(), ctx.clone());
    index.build_in_background(move |idx| {
        metrics::report("index_ms", idx.build_time.as_millis());
        s.lock().unwrap().clear();
        c.request_repaint();
    });
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        glass::apply(cc, true);

        let ctx = cc.egui_ctx.clone();
        let index = IndexHandle::default();
        let status = Arc::new(Mutex::new(String::new()));
        start_indexing(&index, &status, &ctx);

        let img = icon::rgba();
        let logo = ctx.load_texture(
            "logo",
            egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.pixels),
            egui::TextureOptions::LINEAR,
        );

        let open_request = Arc::new(AtomicBool::new(false));
        let rebuild_request = Arc::new(AtomicBool::new(false));
        let (o, r, c) = (open_request.clone(), rebuild_request.clone(), ctx.clone());
        let tray = tray::create(&format!("SearchMate (egui) - {HOTKEY}"), move |cmd| {
            match cmd {
                TrayCommand::Open => o.store(true, Ordering::Release),
                TrayCommand::RebuildIndex => r.store(true, Ordering::Release),
                TrayCommand::Quit => std::process::exit(0),
                TrayCommand::OpenExplorer => {
                    let _ = searchmate_core::system::open_explorer(None);
                }
                // Only the Slint app has these settings.
                TrayCommand::Screenshot | TrayCommand::Tasks | TrayCommand::Settings | TrayCommand::Startup | TrayCommand::MainExplorer | TrayCommand::Update => {}
            }
            c.request_repaint();
        })
        .map_err(|e| eprintln!("tray icon not created: {e}"))
        .ok();

        let toggle = Arc::new(AtomicBool::new(false));
        let t = toggle.clone();
        hotkey::on_press("", move |_| {
            t.store(true, Ordering::Release);
            ctx.request_repaint();
        });
        let hk = hotkey::register(HOTKEY)
        .map_err(|e| eprintln!("hotkey {HOTKEY} not registered: {e}"))
        .ok();

        App {
            index,
            query: String::new(),
            hits: Vec::new(),
            selected: 0,
            scroll_to_selected: false,
            status,
            toggle,
            open_request,
            rebuild_request,
            logo,
            visible: true,
            had_focus: false,
            focus_input: true,
            frames: 0,
            demo_done: false,
            last_height: 0.0,
            _hotkey: hk,
            _tray: tray,
        }
    }

    fn hide(&mut self, ctx: &egui::Context) {
        self.visible = false;
        self.had_focus = false;
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    fn show(&mut self, ctx: &egui::Context) {
        self.query.clear();
        self.hits.clear();
        self.selected = 0;
        self.visible = true;
        self.focus_input = true;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn run_search(&mut self) {
        self.hits = search(&self.index.get(), &self.query, MAX_RESULTS);
        self.selected = 0;
        self.scroll_to_selected = true;
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        let (down, up, enter, esc, copy, mods) = ctx.input_mut(|i| {
            let mods = i.modifiers;
            (
                i.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
                i.key_pressed(Key::Enter),
                i.consume_key(egui::Modifiers::NONE, Key::Escape),
                i.consume_key(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, Key::C),
                mods,
            )
        });
        if esc {
            self.hide(ctx);
            return;
        }
        let n = self.hits.len();
        if n == 0 {
            return;
        }
        if down {
            self.selected = (self.selected + 1).min(n - 1);
            self.scroll_to_selected = true;
        }
        if up {
            self.selected = self.selected.saturating_sub(1);
            self.scroll_to_selected = true;
        }
        if copy {
            Action::Copy.run(&self.hits[self.selected].path);
        }
        if enter {
            Action::from_mods(mods.ctrl, mods.shift, mods.alt).run(&self.hits[self.selected].path);
            self.hide(ctx);
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.open_request.swap(false, Ordering::Acquire) {
            self.show(ctx);
        }
        if self.rebuild_request.swap(false, Ordering::Acquire) {
            start_indexing(&self.index, &self.status, ctx);
        }
        if self.toggle.swap(false, Ordering::Acquire) {
            if self.visible {
                self.hide(ctx);
            } else {
                self.show(ctx);
            }
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.frames += 1;
        if self.frames == 1 {
            if let Some(m) = ctx.input(|i| i.viewport().monitor_size) {
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2((m.x - WIDTH) / 2.0, m.y * 0.22)));
            }
            ctx.request_repaint();
        } else if self.frames == 2 {
            metrics::report("first_frame_ms", format!("{:.1}", metrics::ms_since_process_start()));
        }

        match ctx.input(|i| i.viewport().focused) {
            Some(true) => self.had_focus = true,
            Some(false) if self.visible && self.had_focus => {
                self.hide(&ctx);
                return;
            }
            _ => {}
        }

        if !self.demo_done && !self.index.get().entries.is_empty() {
            self.demo_done = true;
            if let Ok(q) = std::env::var("SEARCHMATE_DEMO_QUERY") {
                self.query = q;
                self.run_search();
            }
        }

        self.handle_keys(&ctx);
        if !self.visible {
            return;
        }

        let rows = self.hits.len().min(8) as f32;
        let height = if self.hits.is_empty() { BAR_H } else { BAR_H + 1.0 + rows * ROW_H + 2.0 * LIST_PAD };
        if height != self.last_height {
            self.last_height = height;
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(WIDTH, height)));
        }

        egui::Frame::NONE
            .fill(Color32::from_white_alpha(6))
            .inner_margin(0)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                self.search_bar(ui);
                if !self.hits.is_empty() {
                    let r = ui.available_rect_before_wrap();
                    ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, Color32::from_white_alpha(20)));
                    ui.add_space(1.0 + LIST_PAD);
                    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(LIST_PAD as i8, 0)).show(ui, |ui| self.results(ui));
                }
            });
    }
}

impl App {
    fn search_bar(&mut self, ui: &mut egui::Ui) {
        ui.allocate_ui_with_layout(vec2(ui.available_width(), BAR_H), Layout::left_to_right(Align::Center), |ui| {
            ui.add_space(18.0);
            ui.add(egui::Image::new(egui::load::SizedTexture::new(self.logo.id(), vec2(17.0, 17.0))));
            ui.add_space(6.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(16.0);
                let status = self.status.lock().unwrap().clone();
                ui.label(RichText::new(status).size(11.0).color(Color32::from_white_alpha(89)));
                let edit = TextEdit::singleline(&mut self.query)
                    .frame(egui::Frame::NONE)
                    .hint_text(RichText::new("Search files").size(16.0).color(Color32::from_white_alpha(115)))
                    .font(FontId::proportional(16.0))
                    .text_color(Color32::WHITE)
                    .desired_width(ui.available_width());
                let resp = ui.add(edit);
                if self.focus_input {
                    resp.request_focus();
                    self.focus_input = false;
                }
                if resp.changed() {
                    self.run_search();
                }
            });
        });
    }

    fn results(&mut self, ui: &mut egui::Ui) {
        let mut clicked = None;
        egui::ScrollArea::vertical().max_height(8.0 * ROW_H).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, hit) in self.hits.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                if i == self.selected && self.scroll_to_selected {
                    resp.scroll_to_me(None);
                }
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let bg = if i == self.selected {
                    Color32::from_white_alpha(28)
                } else if resp.hovered() {
                    Color32::from_white_alpha(12)
                } else {
                    Color32::TRANSPARENT
                };
                let painter = ui.painter();
                painter.rect_filled(rect, 8.0, bg);

                let (badge, [r, g, b]) = file_badge(&hit.name, hit.is_dir);
                let tint = Color32::from_rgb(r, g, b);
                let badge_rect = Rect::from_min_size(rect.min + vec2(10.0, 10.0), vec2(30.0, 20.0));
                painter.rect_filled(badge_rect, 5.0, Color32::from_rgba_unmultiplied(r, g, b, 36));
                painter.text(badge_rect.center(), Align2::CENTER_CENTER, badge, FontId::proportional(8.5), tint);

                let text_rect =
                    Rect::from_min_max(pos2(badge_rect.right() + 10.0, rect.top() + 5.0), pos2(rect.right() - 12.0, rect.bottom() - 4.0));
                let mut child = ui.new_child(UiBuilder::new().max_rect(text_rect).layout(Layout::top_down(Align::Min)));
                child.spacing_mut().item_spacing = Vec2::new(0.0, 0.0);
                child.add(Label::new(RichText::new(&hit.name).size(13.0).color(Color32::from_white_alpha(235))).truncate().selectable(false));
                child.add(
                    Label::new(RichText::new(&hit.path).size(10.5).color(Color32::from_white_alpha(107)))
                        .truncate()
                        .selectable(false),
                );

                if resp.clicked() {
                    clicked = Some(i);
                }
            }
        });
        self.scroll_to_selected = false;
        if let Some(i) = clicked {
            self.selected = i;
            Action::Open.run(&self.hits[i].path);
            let ctx = ui.ctx().clone();
            self.hide(&ctx);
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("SearchMate (egui)")
            .with_icon({
                let img = icon::rgba();
                egui::IconData { rgba: img.pixels, width: img.width, height: img.height }
            })
            .with_inner_size([WIDTH, BAR_H])
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_always_on_top()
            .with_active(true),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native("SearchMate (egui)", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
