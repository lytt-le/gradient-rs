use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Key, KeyboardShortcut, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};

use crate::export::{self, ExportJob};
use crate::model::{self, Blend, Document, Easing, Gradient, Interp, Shape, Stop};
use crate::render::{self, Depth};

const HANDLE_R: f32 = 7.0;
const MAX_UNDO: usize = 200;

/// Settings for the next gradient drawn on the canvas (Photoshop's "tool options").
struct Tool {
    shape: Shape,
    color_a: [u8; 4],
    color_b: [u8; 4],
    to_transparent: bool,
    randomize: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Start,
    End,
    Body,
}

enum Drag {
    None,
    /// Drawing a brand-new gradient; `origin` is the press point in screen space.
    Drawing { id: u64, origin: Pos2 },
    /// Moving an existing gradient's handle or the whole line.
    Handle { id: u64, part: Part, press: [f32; 2], start: [f32; 2], end: [f32; 2] },
}

struct Preview {
    tex: TextureHandle,
    doc: Document,
    size: [usize; 2],
}

pub struct App {
    doc: Document,
    selected: Option<u64>,
    selected_stop: usize,
    stop_drag: Option<usize>,
    committed: Document,
    undo: Vec<Document>,
    redo: Vec<Document>,
    tool: Tool,
    drag: Drag,
    preview: Option<Preview>,
    last_render: Duration,
    bar_tex: Option<TextureHandle>,
    show_guides: bool,
    depth: Depth,
    job: Option<ExportJob>,
    status: Option<(String, Instant)>,
    project_path: Option<PathBuf>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        let doc = export::autosave_path()
            .filter(|p| p.exists())
            .and_then(|p| export::load_project(&p).ok())
            .unwrap_or_else(|| {
                let mut d = Document::default();
                d.surprise();
                d
            });
        Self {
            committed: doc.clone(),
            doc,
            selected: None,
            selected_stop: 0,
            stop_drag: None,
            undo: Vec::new(),
            redo: Vec::new(),
            tool: Tool {
                shape: Shape::Radial,
                color_a: model::random_color(),
                color_b: model::random_color(),
                to_transparent: true,
                randomize: true,
            },
            drag: Drag::None,
            preview: None,
            last_render: Duration::ZERO,
            bar_tex: None,
            show_guides: true,
            depth: Depth::Eight,
            job: None,
            status: None,
            project_path: None,
        }
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    fn selected_gradient(&mut self) -> Option<&mut Gradient> {
        let id = self.selected?;
        self.doc.get_mut(id)
    }

    // ---------------------------------------------------------------- history

    /// Record a history step once an interaction has finished (no buttons held),
    /// so a whole drag or colour-picker session becomes a single undo step.
    fn commit_if_changed(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.pointer.any_down()) || self.doc == self.committed {
            return;
        }
        let prev = std::mem::replace(&mut self.committed, self.doc.clone());
        self.undo.push(prev);
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
        export::autosave(&self.doc);
    }

    fn undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.doc, prev));
            self.after_history_jump();
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.doc, next));
            self.after_history_jump();
        }
    }

    fn after_history_jump(&mut self) {
        self.committed = self.doc.clone();
        if self.selected.is_some_and(|id| self.doc.index_of(id).is_none()) {
            self.selected = None;
        }
        self.drag = Drag::None;
        export::autosave(&self.doc);
    }

    // ------------------------------------------------------------- operations

    fn delete_selected(&mut self) {
        if let Some(i) = self.selected.and_then(|id| self.doc.index_of(id)) {
            self.doc.gradients.remove(i);
            self.selected = None;
        }
    }

    fn duplicate_selected(&mut self) {
        if let Some(i) = self.selected.and_then(|id| self.doc.index_of(id)) {
            let mut g = self.doc.gradients[i].clone();
            g.id = self.doc.alloc_id();
            g.name = format!("{} copy", g.name);
            for p in [&mut g.start, &mut g.end] {
                p[0] += 0.03;
                p[1] += 0.03;
            }
            self.selected = Some(g.id);
            self.doc.gradients.insert(i + 1, g);
        }
    }

    fn new_document(&mut self) {
        let (w, h) = (self.doc.width, self.doc.height);
        self.doc = Document { width: w, height: h, ..Default::default() };
        self.selected = None;
        self.project_path = None;
    }

    fn open_project(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("Gradient project", &["json"]).pick_file() else { return };
        match export::load_project(&path) {
            Ok(d) => {
                self.doc = d;
                self.selected = None;
                self.project_path = Some(path);
                self.toast("Project opened");
            }
            Err(e) => self.toast(format!("Couldn't open: {e}")),
        }
    }

    fn save_project(&mut self) {
        let mut dlg = rfd::FileDialog::new().add_filter("Gradient project", &["json"]).set_file_name("gradient.json");
        if let Some(p) = &self.project_path {
            if let Some(dir) = p.parent() {
                dlg = dlg.set_directory(dir);
            }
            if let Some(name) = p.file_name() {
                dlg = dlg.set_file_name(name.to_string_lossy());
            }
        }
        let Some(path) = dlg.save_file() else { return };
        match export::save_project(&self.doc, &path) {
            Ok(()) => {
                self.toast(format!("Saved {}", path.display()));
                self.project_path = Some(path);
            }
            Err(e) => self.toast(format!("Couldn't save: {e}")),
        }
    }

    fn start_export(&mut self) {
        if self.job.is_some() {
            return;
        }
        let name = format!("gradient-{}x{}.png", self.doc.width, self.doc.height);
        let mut dlg = rfd::FileDialog::new().add_filter("PNG image", &["png"]).set_file_name(name);
        if let Some(pics) = dirs::picture_dir() {
            dlg = dlg.set_directory(pics);
        }
        let Some(mut path) = dlg.save_file() else { return };
        if path.extension().is_none() {
            path.set_extension("png");
        }
        self.job = Some(ExportJob::start(self.doc.clone(), path, self.depth));
    }

    // -------------------------------------------------------------- shortcuts

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let sc = |m, k| KeyboardShortcut::new(m, k);
        let cmd_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let pressed = |s: KeyboardShortcut| ctx.input_mut(|i| i.consume_shortcut(&s));
        if pressed(sc(cmd_shift, Key::Z)) || pressed(sc(Modifiers::COMMAND, Key::Y)) {
            self.redo();
        }
        if pressed(sc(Modifiers::COMMAND, Key::Z)) {
            self.undo();
        }
        if pressed(sc(Modifiers::COMMAND, Key::S)) {
            self.save_project();
        }
        if pressed(sc(Modifiers::COMMAND, Key::O)) {
            self.open_project();
        }
        if pressed(sc(Modifiers::COMMAND, Key::E)) {
            self.start_export();
        }
        if pressed(sc(Modifiers::COMMAND, Key::D)) {
            self.duplicate_selected();
        }
        if ctx.text_edit_focused() {
            return;
        }
        if pressed(sc(Modifiers::NONE, Key::Delete)) || pressed(sc(Modifiers::NONE, Key::Backspace)) {
            self.delete_selected();
        }
        if pressed(sc(Modifiers::NONE, Key::Escape)) {
            self.selected = None;
        }
        if pressed(sc(Modifiers::NONE, Key::H)) {
            self.show_guides = !self.show_guides;
        }
        for (k, s) in [(Key::Num1, Shape::Linear), (Key::Num2, Shape::Radial), (Key::Num3, Shape::Angle), (Key::Num4, Shape::Reflected), (Key::Num5, Shape::Diamond)] {
            if pressed(sc(Modifiers::NONE, k)) {
                self.tool.shape = s;
            }
        }
    }

    // ---------------------------------------------------------------- toolbar

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui.button("New").clicked() {
                self.new_document();
            }
            if ui.button("Open…").on_hover_text("Ctrl+O").clicked() {
                self.open_project();
            }
            if ui.button("Save…").on_hover_text("Ctrl+S").clicked() {
                self.save_project();
            }
            ui.separator();
            if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("Undo")).on_hover_text("Undo (Ctrl+Z)").clicked() {
                self.undo();
            }
            if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("Redo")).on_hover_text("Redo (Ctrl+Shift+Z)").clicked() {
                self.redo();
            }
            if ui.button("Surprise me").on_hover_text("Replace everything with random colour blobs").clicked() {
                self.doc.surprise();
                self.selected = None;
            }
            ui.separator();

            ui.label("New gradient:");
            for s in Shape::ALL {
                ui.selectable_value(&mut self.tool.shape, s, s.label());
            }
            ui.separator();
            ui.color_edit_button_srgba_unmultiplied(&mut self.tool.color_a);
            ui.label("to");
            if self.tool.to_transparent {
                ui.toggle_value(&mut self.tool.to_transparent, "transparent").on_hover_text("Click to fade to a second colour instead");
            } else {
                ui.color_edit_button_srgba_unmultiplied(&mut self.tool.color_b);
                if ui.small_button("x").on_hover_text("Fade to transparent instead").clicked() {
                    self.tool.to_transparent = true;
                }
            }
            if ui.button("Shuffle").on_hover_text("New random colours").clicked() {
                self.tool.color_a = model::random_color();
                self.tool.color_b = model::random_color();
            }
            ui.checkbox(&mut self.tool.randomize, "Random each time");

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let busy = self.job.is_some();
                if ui.add_enabled(!busy, egui::Button::new("Export PNG…")).on_hover_text("Ctrl+E").clicked() {
                    self.start_export();
                }
            });
        });
    }

    // ----------------------------------------------------------------- canvas

    fn canvas(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let area = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(area, Sense::click_and_drag());
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0.0, Color32::from_gray(22));

        // Fit the document's aspect ratio inside the area, snapped to physical pixels
        // so the preview texture maps 1:1 onto the screen.
        let ppp = ctx.pixels_per_point();
        let inner = area.shrink(28.0);
        let aspect = self.doc.aspect();
        let mut size = inner.size();
        if size.x / size.y.max(1.0) > aspect {
            size.x = size.y * aspect;
        } else {
            size.y = size.x / aspect;
        }
        let px_w = (size.x * ppp).round().max(1.0) as usize;
        let px_h = (size.y * ppp).round().max(1.0) as usize;
        let min = inner.center() - size / 2.0;
        let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
        let rect = Rect::from_min_size(min, vec2(px_w as f32 / ppp, px_h as f32 / ppp));

        self.handle_canvas_input(&ctx, &resp, rect);
        self.update_preview(&ctx, [px_w, px_h]);

        // shadow + image
        painter.rect_filled(rect.expand(1.0).translate(vec2(0.0, 3.0)), 4.0, Color32::from_black_alpha(90));
        if let Some(p) = &self.preview {
            painter.image(p.tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        self.draw_guides(&painter, rect);

        if self.doc.gradients.is_empty() {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Drag anywhere to draw a gradient",
                egui::FontId::proportional(18.0),
                Color32::from_white_alpha(140),
            );
        }
        painter.text(
            area.left_bottom() + vec2(10.0, -8.0),
            Align2::LEFT_BOTTOM,
            format!(
                "{}×{}  ·  drag to draw  ·  Shift snaps 15°  ·  drag handles to edit  ·  Ctrl-drag draws over handles  ·  H hides guides  ·  {:.0} ms",
                self.doc.width,
                self.doc.height,
                self.last_render.as_secs_f32() * 1000.0
            ),
            egui::FontId::proportional(11.5),
            Color32::from_white_alpha(90),
        );
    }

    fn update_preview(&mut self, ctx: &egui::Context, full: [usize; 2]) {
        // While dragging, drop to half resolution if a full render is too slow to keep up.
        let interacting = ctx.input(|i| i.pointer.any_down());
        let size = if interacting && self.last_render > Duration::from_millis(30) {
            [(full[0] / 2).max(1), (full[1] / 2).max(1)]
        } else {
            full
        };
        if self.preview.as_ref().is_some_and(|p| p.size == size && p.doc == self.doc) {
            return;
        }
        let t0 = Instant::now();
        let rgb = render::render(&self.doc, size[0] as u32, size[1] as u32, Depth::Eight, None);
        if size == full {
            self.last_render = t0.elapsed();
        }
        let img = egui::ColorImage::from_rgb(size, &rgb);
        match &mut self.preview {
            Some(p) => {
                p.tex.set(img, TextureOptions::LINEAR);
                p.size = size;
                p.doc = self.doc.clone();
            }
            None => {
                let tex = ctx.load_texture("preview", img, TextureOptions::LINEAR);
                self.preview = Some(Preview { tex, doc: self.doc.clone(), size });
            }
        }
    }

    fn hit_test(&self, rect: Rect, p: Pos2) -> Option<(u64, Part)> {
        let to_screen = |n: [f32; 2]| pos2(rect.min.x + n[0] * rect.width(), rect.min.y + n[1] * rect.height());
        // Selected gradient wins, then top-most first.
        let order = self
            .selected
            .into_iter()
            .chain(self.doc.gradients.iter().rev().map(|g| g.id))
            .filter_map(|id| self.doc.gradients.iter().find(|g| g.id == id));
        let mut body_hit = None;
        for g in order {
            if !g.visible || (!self.show_guides && Some(g.id) != self.selected) {
                continue;
            }
            let (a, b) = (to_screen(g.start), to_screen(g.end));
            if p.distance(b) <= HANDLE_R + 3.0 {
                return Some((g.id, Part::End));
            }
            if p.distance(a) <= HANDLE_R + 3.0 {
                return Some((g.id, Part::Start));
            }
            if body_hit.is_none() && dist_to_segment(p, a, b) <= 5.0 {
                body_hit = Some((g.id, Part::Body));
            }
        }
        body_hit
    }

    fn handle_canvas_input(&mut self, ctx: &egui::Context, resp: &egui::Response, rect: Rect) {
        let to_norm = |p: Pos2| [(p.x - rect.min.x) / rect.width(), (p.y - rect.min.y) / rect.height()];
        let to_screen = |n: [f32; 2]| pos2(rect.min.x + n[0] * rect.width(), rect.min.y + n[1] * rect.height());
        let shift = ctx.input(|i| i.modifiers.shift);
        // Ctrl-drag always draws a new gradient, even on top of an existing handle.
        let force_new = ctx.input(|i| i.modifiers.command);

        if let Some(hover) = resp.hover_pos() {
            let icon = match (&self.drag, self.hit_test(rect, hover)) {
                (Drag::Handle { .. }, _) => egui::CursorIcon::Grabbing,
                (Drag::None, Some(_)) => egui::CursorIcon::Grab,
                _ => egui::CursorIcon::Crosshair,
            };
            ctx.set_cursor_icon(icon);
        }

        if resp.clicked() {
            self.selected = resp.interact_pointer_pos().and_then(|p| self.hit_test(rect, p)).map(|(id, _)| id);
        }

        if resp.drag_started() {
            let press = ctx.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos());
            if let Some(press) = press {
                if let Some((id, part)) = self.hit_test(rect, press).filter(|_| !force_new) {
                    let g = self.doc.gradients.iter().find(|g| g.id == id).unwrap();
                    self.drag = Drag::Handle { id, part, press: to_norm(press), start: g.start, end: g.end };
                    self.selected = Some(id);
                } else {
                    let id = self.doc.alloc_id();
                    let b = (!self.tool.to_transparent).then_some(self.tool.color_b);
                    let n = to_norm(press);
                    self.doc.gradients.push(model::new_gradient(id, self.tool.shape, self.tool.color_a, b, n, n));
                    self.selected = Some(id);
                    self.selected_stop = 0;
                    self.drag = Drag::Drawing { id, origin: press };
                }
            }
        }

        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            match self.drag {
                Drag::Drawing { id, origin } => {
                    let end = if shift { snap_angle(origin, pos) } else { pos };
                    if let Some(g) = self.doc.get_mut(id) {
                        g.end = to_norm(end);
                    }
                }
                Drag::Handle { id, part, press, start, end } => {
                    let now = to_norm(pos);
                    let delta = [now[0] - press[0], now[1] - press[1]];
                    let moved = |p: [f32; 2]| [p[0] + delta[0], p[1] + delta[1]];
                    if let Some(g) = self.doc.get_mut(id) {
                        match part {
                            Part::Body => {
                                g.start = moved(start);
                                g.end = moved(end);
                            }
                            Part::Start => {
                                let p = to_screen(moved(start));
                                g.start = to_norm(if shift { snap_angle(to_screen(end), p) } else { p });
                            }
                            Part::End => {
                                let p = to_screen(moved(end));
                                g.end = to_norm(if shift { snap_angle(to_screen(start), p) } else { p });
                            }
                        }
                    }
                }
                Drag::None => {}
            }
        }

        if resp.drag_stopped() {
            if let Drag::Drawing { id, .. } = self.drag {
                let tiny = self.doc.gradients.iter().find(|g| g.id == id).is_none_or(|g| to_screen(g.start).distance(to_screen(g.end)) < 3.0);
                if tiny {
                    if let Some(i) = self.doc.index_of(id) {
                        self.doc.gradients.remove(i);
                    }
                    self.selected = None;
                } else if self.tool.randomize {
                    self.tool.color_a = model::random_color();
                    self.tool.color_b = model::random_color();
                }
            }
            self.drag = Drag::None;
        }
    }

    fn draw_guides(&self, painter: &egui::Painter, rect: Rect) {
        let to_screen = |n: [f32; 2]| pos2(rect.min.x + n[0] * rect.width(), rect.min.y + n[1] * rect.height());
        let shadow = Stroke::new(3.5, Color32::from_black_alpha(140));
        for g in &self.doc.gradients {
            let sel = Some(g.id) == self.selected;
            if !g.visible || !(sel || self.show_guides) {
                continue;
            }
            let (a, b) = (to_screen(g.start), to_screen(g.end));
            if sel {
                if matches!(g.shape, Shape::Radial) {
                    let r = a.distance(b);
                    painter.circle_stroke(a, r, Stroke::new(1.0, Color32::from_white_alpha(70)));
                }
                painter.line_segment([a, b], shadow);
                painter.line_segment([a, b], Stroke::new(1.5, Color32::WHITE));
                let stops = g.sorted_stops();
                let first = stops.first().map(|s| s.color).unwrap_or([255; 4]);
                let last = stops.last().map(|s| s.color).unwrap_or([255; 4]);
                for (p, c) in [(a, first), (b, last)] {
                    painter.circle_filled(p, HANDLE_R + 1.5, Color32::from_black_alpha(160));
                    painter.circle_filled(p, HANDLE_R, Color32::WHITE);
                    painter.circle_filled(p, HANDLE_R - 2.0, Color32::from_rgb(c[0], c[1], c[2]));
                }
                // midpoint tick shows where the line can be grabbed to move it
                let mid = a + (b - a) * 0.5;
                painter.circle_filled(mid, 2.5, Color32::WHITE);
            } else {
                painter.line_segment([a, b], Stroke::new(2.0, Color32::from_black_alpha(70)));
                painter.line_segment([a, b], Stroke::new(1.0, Color32::from_white_alpha(80)));
                painter.circle_stroke(a, 3.5, Stroke::new(1.0, Color32::from_white_alpha(110)));
                painter.circle_filled(b, 3.0, Color32::from_white_alpha(110));
            }
        }
    }

    // ------------------------------------------------------------ side panel

    fn side_panel(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(6.0);
            ui.heading("Layers");
            self.layer_list(ui);
            ui.add_space(8.0);
            ui.separator();

            if self.selected.is_some() {
                ui.heading("Gradient");
                self.gradient_props(ui);
                ui.add_space(8.0);
                ui.separator();
            }

            ui.heading("Canvas");
            egui::Grid::new("canvas").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                ui.label("Background");
                ui.color_edit_button_srgb(&mut self.doc.background);
                ui.end_row();
                ui.label("Grain");
                ui.add(egui::Slider::new(&mut self.doc.grain, 0.0..=1.0).fixed_decimals(2));
                ui.end_row();
            });
            ui.add_space(8.0);
            ui.separator();

            ui.heading("Export");
            self.export_ui(ui);
        });
    }

    fn layer_list(&mut self, ui: &mut Ui) {
        if self.doc.gradients.is_empty() {
            ui.weak("No gradients yet — drag on the canvas.");
            return;
        }
        let n = self.doc.gradients.len();
        let mut action: Option<(usize, i32)> = None; // (index, -1 down / +1 up / 0 delete)
        for i in (0..n).rev() {
            let g = &mut self.doc.gradients[i];
            ui.horizontal(|ui| {
                ui.checkbox(&mut g.visible, "").on_hover_text("Visible");
                let (sw, _) = ui.allocate_exact_size(vec2(26.0, 14.0), Sense::hover());
                paint_swatch(ui.painter(), sw, g);
                let sel = Some(g.id) == self.selected;
                if ui.selectable_label(sel, &g.name).clicked() {
                    self.selected = if sel { None } else { Some(g.id) };
                    self.selected_stop = 0;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(ui, Icon::Delete, true).on_hover_text("Delete").clicked() {
                        action = Some((i, 0));
                    }
                    if icon_button(ui, Icon::Down, i > 0).on_hover_text("Move down").clicked() {
                        action = Some((i, -1));
                    }
                    if icon_button(ui, Icon::Up, i + 1 < n).on_hover_text("Move up").clicked() {
                        action = Some((i, 1));
                    }
                });
            });
        }
        match action {
            Some((i, 0)) => {
                let g = self.doc.gradients.remove(i);
                if Some(g.id) == self.selected {
                    self.selected = None;
                }
            }
            Some((i, d)) => self.doc.gradients.swap(i, (i as i32 + d) as usize),
            None => {}
        }
    }

    fn gradient_props(&mut self, ui: &mut Ui) {
        let mut duplicate = false;
        let mut delete = false;
        let Some(g) = self.selected_gradient() else { return };
        egui::Grid::new("props").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Name");
            ui.text_edit_singleline(&mut g.name);
            ui.end_row();
            ui.label("Shape");
            enum_combo(ui, "shape", &mut g.shape, &Shape::ALL, |s| s.label());
            ui.end_row();
            ui.label("Blend");
            enum_combo(ui, "blend", &mut g.blend, &Blend::ALL, |s| s.label());
            ui.end_row();
            ui.label("Opacity");
            ui.add(egui::Slider::new(&mut g.opacity, 0.0..=1.0).fixed_decimals(2));
            ui.end_row();
            ui.label("Falloff");
            enum_combo(ui, "easing", &mut g.easing, &Easing::ALL, |s| s.label());
            ui.end_row();
            ui.label("Mix colours in");
            enum_combo(ui, "interp", &mut g.interp, &Interp::ALL, |s| s.label());
            ui.end_row();
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Reverse").clicked() {
                for s in &mut g.stops {
                    s.pos = 1.0 - s.pos;
                }
            }
            if ui.button("Swap ends").on_hover_text("Swap the start and end points").clicked() {
                std::mem::swap(&mut g.start, &mut g.end);
            }
            duplicate = ui.button("Duplicate").on_hover_text("Ctrl+D").clicked();
            delete = ui.button("Delete").on_hover_text("Del").clicked();
        });
        ui.add_space(8.0);
        ui.label("Colour stops");
        self.stops_editor(ui);
        if duplicate {
            self.duplicate_selected();
        }
        if delete {
            self.delete_selected();
        }
    }

    fn stops_editor(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let Some(id) = self.selected else { return };
        let Some(gi) = self.doc.index_of(id) else { return };
        let width = ui.available_width().max(120.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(width, 46.0), Sense::click_and_drag());
        let bar = Rect::from_min_size(rect.min + vec2(6.0, 0.0), vec2(rect.width() - 12.0, 26.0));
        let painter = ui.painter_at(rect.expand(2.0));

        // Ramp preview over a checkerboard (shows alpha).
        let mut shown = self.doc.gradients[gi].clone();
        shown.opacity = 1.0;
        shown.easing = Easing::Linear;
        let n = (bar.width() * ctx.pixels_per_point()).round().max(2.0) as usize;
        let lut = render::build_lut(&shown, n);
        let px: Vec<u8> = lut.iter().flat_map(|c| c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
        let img = egui::ColorImage::from_rgba_premultiplied([n, 1], &px);
        match &mut self.bar_tex {
            Some(t) => t.set(img, TextureOptions::LINEAR),
            None => self.bar_tex = Some(ctx.load_texture("stops", img, TextureOptions::LINEAR)),
        }
        paint_checker(&painter, bar, 6.0);
        if let Some(t) = &self.bar_tex {
            painter.image(t.id(), bar, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        painter.rect_stroke(bar, 2.0, Stroke::new(1.0, Color32::from_gray(90)), StrokeKind::Outside);

        let g = &mut self.doc.gradients[gi];
        if self.selected_stop >= g.stops.len() {
            self.selected_stop = 0;
        }
        let stop_x = |pos: f32| bar.left() + pos * bar.width();
        let pos_at = |x: f32| ((x - bar.left()) / bar.width()).clamp(0.0, 1.0);
        let nearest = |g: &Gradient, p: Pos2| -> Option<usize> {
            g.stops
                .iter()
                .enumerate()
                .map(|(i, s)| (i, (stop_x(s.pos) - p.x).abs()))
                .filter(|(_, d)| *d < 9.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i)
        };

        if resp.double_clicked()
            && let Some(p) = resp.interact_pointer_pos()
            && bar.expand2(vec2(0.0, 2.0)).contains(p)
        {
            let pos = pos_at(p.x);
            let c = straight_color(&render::build_lut(&shown, 1025)[(pos * 1024.0).round() as usize]);
            g.stops.push(Stop { pos, color: c });
            self.selected_stop = g.stops.len() - 1;
        } else if (resp.clicked() || resp.drag_started())
            && let Some(p) = ctx.input(|i| i.pointer.press_origin())
            && let Some(i) = nearest(g, p) {
                self.selected_stop = i;
                self.stop_drag = resp.drag_started().then_some(i);
            }
        if resp.dragged()
            && let (Some(i), Some(p)) = (self.stop_drag, resp.interact_pointer_pos())
            && let Some(s) = g.stops.get_mut(i)
        {
            s.pos = pos_at(p.x);
        }
        if resp.drag_stopped() {
            self.stop_drag = None;
        }
        resp.on_hover_text("Drag markers to move · double-click the bar to add a stop");

        // Markers.
        for (i, s) in g.stops.iter().enumerate() {
            let x = stop_x(s.pos);
            let tip = pos2(x, bar.bottom() + 2.0);
            let sel = i == self.selected_stop;
            let outline = if sel { Color32::WHITE } else { Color32::from_gray(150) };
            painter.add(egui::Shape::convex_polygon(
                vec![tip, pos2(x + 5.0, tip.y + 6.0), pos2(x - 5.0, tip.y + 6.0)],
                outline,
                Stroke::NONE,
            ));
            let sq = Rect::from_center_size(pos2(x, tip.y + 12.0), Vec2::splat(11.0));
            paint_checker(&painter, sq, 3.0);
            let c = s.color;
            painter.rect_filled(sq, 2.0, Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]));
            painter.rect_stroke(sq, 2.0, Stroke::new(if sel { 2.0 } else { 1.0 }, outline), StrokeKind::Outside);
        }

        // Selected stop details.
        let can_delete = g.stops.len() > 1;
        let mut remove = false;
        if let Some(s) = g.stops.get_mut(self.selected_stop) {
            ui.horizontal(|ui| {
                ui.color_edit_button_srgba_unmultiplied(&mut s.color);
                let mut pct = s.pos * 100.0;
                if ui.add(egui::DragValue::new(&mut pct).range(0.0..=100.0).suffix(" %").speed(0.5)).changed() {
                    s.pos = pct / 100.0;
                }
                ui.label("alpha");
                ui.add(egui::DragValue::new(&mut s.color[3]).range(0..=255));
                remove = ui.add_enabled(can_delete, egui::Button::new("Remove")).clicked();
            });
        }
        if remove {
            g.stops.remove(self.selected_stop);
            self.selected_stop = 0;
        }
        if ui.button("+ Add stop").clicked() {
            // Put it in the middle of the largest gap.
            let mut sorted: Vec<f32> = g.stops.iter().map(|s| s.pos).collect();
            sorted.sort_by(f32::total_cmp);
            let mut edges = vec![0.0];
            edges.extend(sorted);
            edges.push(1.0);
            let (a, b) = edges.windows(2).map(|w| (w[0], w[1])).max_by(|x, y| (x.1 - x.0).total_cmp(&(y.1 - y.0))).unwrap_or((0.0, 1.0));
            let pos = (a + b) / 2.0;
            let c = straight_color(&render::build_lut(&shown, 1025)[(pos * 1024.0).round() as usize]);
            g.stops.push(Stop { pos, color: c });
            self.selected_stop = g.stops.len() - 1;
        }
    }

    fn export_ui(&mut self, ui: &mut Ui) {
        let screen = ui.ctx().input(|i| {
            let v = i.viewport();
            v.monitor_size.zip(v.native_pixels_per_point).map(|(s, p)| ((s.x * p).round() as u32, (s.y * p).round() as u32))
        });
        let mut presets: Vec<(String, u32, u32)> = Vec::new();
        if let Some((w, h)) = screen {
            presets.push((format!("This screen ({w}×{h})"), w, h));
        }
        for (name, w, h) in [
            ("1080p", 1920, 1080),
            ("1440p", 2560, 1440),
            ("Ultrawide 1440p", 3440, 1440),
            ("4K", 3840, 2160),
            ("5K", 5120, 2880),
            ("8K", 7680, 4320),
            ("Phone", 1440, 3120),
        ] {
            presets.push((format!("{name} ({w}×{h})"), w, h));
        }
        let current = presets.iter().find(|p| p.1 == self.doc.width && p.2 == self.doc.height).map(|p| p.0.clone()).unwrap_or_else(|| "Custom".into());

        egui::Grid::new("export").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Size");
            egui::ComboBox::from_id_salt("preset").selected_text(current).show_ui(ui, |ui| {
                for (name, w, h) in &presets {
                    if ui.selectable_label(self.doc.width == *w && self.doc.height == *h, name).clicked() {
                        self.doc.width = *w;
                        self.doc.height = *h;
                    }
                }
            });
            ui.end_row();
            ui.label("");
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut self.doc.width).range(16..=16384).suffix(" px"));
                ui.label("×");
                ui.add(egui::DragValue::new(&mut self.doc.height).range(16..=16384).suffix(" px"));
                if ui.small_button("Swap").on_hover_text("Swap width and height").clicked() {
                    std::mem::swap(&mut self.doc.width, &mut self.doc.height);
                }
            });
            ui.end_row();
            ui.label("Format");
            ui.vertical(|ui| {
                ui.radio_value(&mut self.depth, Depth::Eight, "PNG 8-bit, dithered")
                    .on_hover_text("Best for wallpapers: displays smoothly on normal 8-bit screens and every app reads it.");
                ui.radio_value(&mut self.depth, Depth::Sixteen, "PNG 16-bit")
                    .on_hover_text("Maximum precision for further editing. Note: many wallpaper setters convert to 8-bit without dithering, which can bring banding back.");
            });
            ui.end_row();
        });
        ui.add_space(6.0);
        if let Some(job) = &self.job {
            ui.add(egui::ProgressBar::new(job.progress()).show_percentage().text(format!("Rendering {}×{}…", self.doc.width, self.doc.height)));
        } else if ui.add_sized([ui.available_width(), 30.0], egui::Button::new("Export PNG…")).clicked() {
            self.start_export();
        }
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(job) = &mut self.job else { return };
        ctx.request_repaint_after(Duration::from_millis(50));
        if let Some(res) = job.poll() {
            let path = job.path.clone();
            self.job = None;
            match res {
                Ok(()) => self.toast(format!("Exported {}", path.display())),
                Err(e) => self.toast(format!("Export failed: {e}")),
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shortcuts(&ctx);
        self.poll_job(&ctx);

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(2.0);
        });
        if let Some((msg, at)) = &self.status {
            if at.elapsed() < Duration::from_secs(5) {
                let msg = msg.clone();
                egui::Panel::bottom("status").show(ui, |ui| ui.label(msg));
                ctx.request_repaint_after(Duration::from_millis(250));
            } else {
                self.status = None;
            }
        }
        egui::Panel::right("side").resizable(true).default_size(340.0).min_size(280.0).show(ui, |ui| self.side_panel(ui));
        egui::CentralPanel::no_frame().show(ui, |ui| self.canvas(ui));

        self.commit_if_changed(&ctx);
    }
}

// ------------------------------------------------------------------ helpers

fn enum_combo<T: Copy + PartialEq>(ui: &mut Ui, id: &str, value: &mut T, all: &[T], label: impl Fn(T) -> &'static str) {
    egui::ComboBox::from_id_salt(id).selected_text(label(*value)).show_ui(ui, |ui| {
        for &v in all {
            ui.selectable_value(value, v, label(v));
        }
    });
}

fn dist_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// Constrain `p` so the line from `origin` is at a multiple of 15°.
fn snap_angle(origin: Pos2, p: Pos2) -> Pos2 {
    let v = p - origin;
    let step = 15f32.to_radians();
    let ang = (v.y.atan2(v.x) / step).round() * step;
    origin + Vec2::angled(ang) * v.length()
}

fn straight_color(premul: &[f32; 4]) -> [u8; 4] {
    let a = premul[3];
    let un = |v: f32| if a > 1e-6 { (v / a).clamp(0.0, 1.0) } else { 0.0 };
    let q = |v: f32| (v * 255.0).round() as u8;
    [q(un(premul[0])), q(un(premul[1])), q(un(premul[2])), q(a.clamp(0.0, 1.0))]
}

fn paint_checker(painter: &egui::Painter, rect: Rect, cell: f32) {
    painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_gray(200));
    let cols = (rect.width() / cell).ceil() as i32;
    let rows = (rect.height() / cell).ceil() as i32;
    for y in 0..rows {
        for x in 0..cols {
            if (x + y) % 2 == 0 {
                let min = rect.min + vec2(x as f32 * cell, y as f32 * cell);
                let r = Rect::from_min_size(min, Vec2::splat(cell)).intersect(rect);
                painter.rect_filled(r, CornerRadius::ZERO, Color32::from_gray(150));
            }
        }
    }
}

/// Tiny ramp swatch for the layer list.
fn paint_swatch(painter: &egui::Painter, rect: Rect, g: &Gradient) {
    paint_checker(painter, rect, 3.5);
    let n = 8;
    let w = rect.width() / n as f32;
    let mut shown = g.clone();
    shown.opacity = 1.0;
    shown.easing = Easing::Linear;
    let lut = render::build_lut(&shown, n);
    for (i, c) in lut.iter().enumerate() {
        let r = Rect::from_min_size(rect.min + vec2(i as f32 * w, 0.0), vec2(w + 0.5, rect.height()));
        let q = c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
        painter.rect_filled(r, CornerRadius::ZERO, Color32::from_rgba_premultiplied(q[0], q[1], q[2], q[3]));
    }
    painter.rect_stroke(rect, 2.0, Stroke::new(1.0, Color32::from_gray(80)), StrokeKind::Outside);
}

#[derive(Clone, Copy)]
enum Icon {
    Up,
    Down,
    Delete,
}

/// Small painted icon button (the bundled font has no arrow / trash glyphs).
fn icon_button(ui: &mut Ui, icon: Icon, enabled: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(18.0), if enabled { Sense::click() } else { Sense::hover() });
    let v = if enabled { ui.style().interact(&resp) } else { &ui.visuals().widgets.noninteractive };
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, 3.0, v.bg_fill);
    }
    let c = rect.center();
    let col = if enabled { v.fg_stroke.color } else { v.fg_stroke.color.gamma_multiply(0.3) };
    let p = ui.painter();
    match icon {
        Icon::Up | Icon::Down => {
            let d = if matches!(icon, Icon::Up) { -1.0 } else { 1.0 };
            let pts = vec![c + vec2(0.0, 4.0 * d), c + vec2(4.5, -3.0 * d), c + vec2(-4.5, -3.0 * d)];
            p.add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
        }
        Icon::Delete => {
            let s = Stroke::new(1.6, col);
            p.line_segment([c + vec2(-4.0, -4.0), c + vec2(4.0, 4.0)], s);
            p.line_segment([c + vec2(4.0, -4.0), c + vec2(-4.0, 4.0)], s);
        }
    }
    resp
}
