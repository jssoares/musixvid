//! Debug overlay drawn with egui on top of the primary output.
//!
//! egui is "immediate mode": every frame we describe the whole UI again in
//! plain code, and egui turns that into triangles for the GPU.

use winit::event::WindowEvent;
use winit::window::Window;

use crate::cards::{self, Cards, Marker};
use crate::inspector::{self, Inspector, InspectorData};
use crate::quality::{PRESETS, Quality};

/// What the overlay shows; the editable fields are written back by the UI.
pub struct OverlayData {
    pub fps: f32,
    pub frame_ms: f32,
    pub time_s: f64,
    pub duration_s: f64,
    pub playing: bool,
    pub has_audio: bool,
    pub section: String,
    pub beat_phase: f32,
    pub scene_size: (u32, u32),
    pub gpu_name: String,
    // editable
    pub preset: usize,
    pub quality: Quality,
    pub exposure: f32,
    pub bloom_intensity: f32,
    // scene file
    pub scene_path: String,
    /// Last load error (the previous scene keeps running meanwhile).
    pub scene_error: Option<String>,
    pub scene_warnings: Vec<String>,
    /// Set by the "reload" button.
    pub reload_scene: bool,
    /// The live scene inspector's input/output.
    pub inspector: InspectorData,
    /// Where each clickable thing is on screen (points), for the cards.
    pub markers: Vec<Marker>,
    /// Scene point at the middle of the screen: new things appear here.
    pub centre: [f32; 3],
    /// The user is flying the camera: show the "how to release" hint.
    pub manual_camera: bool,
    /// Open track: the corner button, and the progress / "drop a track" card.
    pub track: cards::track::TrackPanel,
    /// Set by the timeline strip: jump the music here.
    pub seek_to: Option<f64>,
    /// Set by the timeline strip: play/pause pressed.
    pub toggle_play: bool,
}

pub struct Overlay {
    ctx: egui::Context,
    state: egui_winit::State,
    renderer: egui_wgpu::Renderer,
    pub visible: bool,
    /// Inspector memory (modified paths, sparkline history).
    pub inspector: Inspector,
    /// Window area left free by the side panel last frame, as
    /// `[x, y, width, height]` in physical pixels. The scene is shown there
    /// so the panel never covers it. None until the panel has been drawn.
    pub scene_area: Option<[f32; 4]>,
    /// The on-screen cards (and whether Advanced is open).
    pub cards: Cards,
    /// Shift/Ctrl/Alt/Super held right now (for `is_paste_key`).
    modifiers: winit::keyboard::ModifiersState,
    /// The timeline strip along the bottom (filled by the app).
    pub timeline: crate::timeline::Timeline,
}

impl Overlay {
    pub fn new(device: &wgpu::Device, window: &Window, format: wgpu::TextureFormat) -> Overlay {
        let ctx = egui::Context::default();
        theme(&ctx);
        let state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            window,
            Some(window.scale_factor() as f32),
            None,
            Some(device.limits().max_texture_dimension_2d as usize),
        );
        let renderer = egui_wgpu::Renderer::new(device, format, egui_wgpu::RendererOptions::default());
        Overlay { ctx, state, renderer, visible: true, inspector: Inspector::default(), scene_area: None, cards: Cards::default(), modifiers: Default::default(), timeline: Default::default() }
    }

    /// Feed a window event to egui. Returns true if egui used it (e.g. a
    /// click on a button) so the app should ignore it.
    pub fn on_event(&mut self, window: &Window, event: &WindowEvent) -> bool {
        if let WindowEvent::ModifiersChanged(m) = event {
            self.modifiers = m.state();
        }
        self.visible && self.state.on_window_event(window, event).consumed
    }

    /// Is this key press a paste (Ctrl+V or a Paste key)? Same test egui
    /// uses; the V is checked by key position too, for non-Latin layouts.
    pub fn is_paste_key(&self, event: &WindowEvent) -> bool {
        use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};
        let WindowEvent::KeyboardInput { event: key, .. } = event else { return false };
        if !key.state.is_pressed() {
            return false;
        }
        let ctrl_only = self.modifiers == winit::keyboard::ModifiersState::CONTROL;
        let v = matches!(&key.logical_key, Key::Character(c) if c.eq_ignore_ascii_case("v"))
            || key.physical_key == PhysicalKey::Code(KeyCode::KeyV);
        key.logical_key == Key::Named(NamedKey::Paste) || (ctrl_only && v)
    }

    /// Is the user typing into a text or number field right now? Then keys
    /// like Esc, Space and Tab belong to that field, not to the app.
    pub fn typing(&self) -> bool {
        self.visible && self.ctx.text_edit_focused()
    }

    /// Give egui pasted text, as if it had read the clipboard itself.
    /// Returns false when no field is being edited (egui then ignores it).
    pub fn paste(&mut self, text: String) -> bool {
        self.state.egui_input_mut().events.push(egui::Event::Paste(text));
        self.ctx.memory(|m| m.focused().is_some())
    }

    /// Build the UI and record its draw into `target` (on top of what's there).
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        window: &Window,
        target: &wgpu::TextureView,
        size: (u32, u32),
        data: &mut OverlayData,
    ) -> Vec<wgpu::CommandBuffer> {
        if !self.visible {
            return Vec::new();
        }
        let input = self.state.take_egui_input(window);
        // Borrow the inspector separately from `ctx` (different fields).
        let insp = &mut self.inspector;
        let card_state = &mut self.cards;
        let timeline = &mut self.timeline;
        let mut free = egui::Rect::NOTHING;
        let output = self.ctx.run_ui(input, |ui| {
            // The full settings panel only when Advanced is on.
            if card_state.advanced {
                free = panel(ui, data, insp);
            }
            let ctx = ui.ctx().clone();
            cards::toolbar(&ctx, card_state, insp, &mut data.inspector, data.centre, &mut data.track);
            cards::cards(&ctx, card_state, insp, &mut data.inspector, &data.markers);
            let act = crate::timeline::draw(&ctx, timeline, data.time_s, data.playing);
            data.seek_to = act.seek;
            data.toggle_play = act.toggle_play;
            if data.manual_camera {
                manual_hint(&ctx);
            }
            cards::track::track_panel(&ctx, &mut data.track);
        });
        self.state.handle_platform_output(window, output.platform_output);

        let ppp = output.pixels_per_point;
        // egui works in points; the GPU viewport wants physical pixels.
        // Cards float over the scene, so it keeps the whole window; only the
        // Advanced panel takes a strip of it.
        self.scene_area = self.cards.advanced.then_some([free.min.x * ppp, free.min.y * ppp, free.width() * ppp, free.height() * ppp]);
        let primitives = self.ctx.tessellate(output.shapes, ppp);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [size.0, size.1], pixels_per_point: ppp };

        for (id, deltas) in &output.textures_delta.set {
            for delta in deltas {
                self.renderer.update_texture(device, queue, *id, delta);
            }
        }
        let extra = self.renderer.update_buffers(device, queue, encoder, &primitives, &screen);
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            // egui-wgpu wants a pass not tied to the encoder's borrow.
            self.renderer.render(&mut pass.forget_lifetime(), &primitives, &screen);
        }
        for id in &output.textures_delta.free {
            self.renderer.free_texture(id);
        }
        extra
    }
}

/// A resizable side panel: performance and scene file on top, then the
/// scene inspector. Every section collapses; TAB hides the whole panel.
/// Returns the area the panel left free (in points), where the scene goes.
fn panel(ui: &mut egui::Ui, d: &mut OverlayData, insp: &mut Inspector) -> egui::Rect {
    egui::Panel::left("overlay").resizable(true).default_size(360.0).min_size(200.0).show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::CollapsingHeader::new("Performance").default_open(true).show(ui, |ui| performance(ui, d));
            egui::CollapsingHeader::new("Scene file").default_open(true).show(ui, |ui| scene_file(ui, d));
            inspector::ui(ui, insp, &mut d.inspector);
            ui.separator();
            ui.small("SPACE play/pause   TAB overlay   ESC quit");
        });
    });
    // Whatever the panel did not take is still available in the root ui.
    ui.available_rect_before_wrap()
}

fn performance(ui: &mut egui::Ui, d: &mut OverlayData) {
    ui.label(format!("{:.0} fps   {:.2} ms", d.fps, d.frame_ms));
    ui.label(&d.gpu_name);
    let state = if d.playing { "playing" } else { "paused" };
    let audio = if d.has_audio { "" } else { " (silent clock)" };
    ui.label(format!("{} / {}  {state}{audio}", mmss(d.time_s), mmss(d.duration_s)));
    ui.label(format!("section: {}", if d.section.is_empty() { "-" } else { &d.section }));
    ui.add(egui::ProgressBar::new(d.beat_phase).desired_width(160.0).text("beat"));
    ui.separator();

    egui::ComboBox::from_label("quality").selected_text(PRESETS[d.preset].name).show_ui(ui, |ui| {
        for (i, p) in PRESETS.iter().enumerate() {
            ui.selectable_value(&mut d.preset, i, p.name);
        }
    });
    ui.label(format!("particles: {}", d.quality.particle_count));
    ui.label(format!(
        "scene: {}x{}  (scale {:.2})  bloom levels: {}",
        d.scene_size.0, d.scene_size.1, d.quality.render_scale, d.quality.bloom_levels
    ));
    ui.add(egui::Slider::new(&mut d.quality.fps_cap, 0..=240).text("fps cap (0 = off)"));
    // Trims multiply the scene's own exposure / bloom.
    ui.add(egui::Slider::new(&mut d.exposure, 0.1..=4.0).text("exposure trim"));
    ui.add(egui::Slider::new(&mut d.bloom_intensity, 0.0..=2.0).text("bloom trim"));
}

fn scene_file(ui: &mut egui::Ui, d: &mut OverlayData) {
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("scene: {}", d.scene_path));
        if ui.button("reload").clicked() {
            d.reload_scene = true;
        }
    });
    if let Some(e) = &d.scene_error {
        ui.colored_label(egui::Color32::from_rgb(255, 90, 90), e);
    }
    for w in &d.scene_warnings {
        ui.colored_label(egui::Color32::from_rgb(230, 190, 80), w);
    }
}

fn mmss(t: f64) -> String {
    let t = t.max(0.0) as u64;
    format!("{}:{:02}", t / 60, t % 60)
}

/// Small corner note while the user's camera is in charge.
fn manual_hint(ctx: &egui::Context) {
    egui::Area::new(egui::Id::unique("manual_camera_hint"))
        .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-12.0, -20.0 - crate::timeline::HEIGHT))
        .interactable(false)
        .show(ctx, |ui| {
            ui.label(egui::RichText::new("manual camera · double-click to release").small().weak());
        });
}

/// The one accent colour used for selection, the open thing's ring and
/// active sliders (a warm amber that reads well over dark scenes).
pub const ACCENT: egui::Color32 = egui::Color32::from_rgb(240, 180, 60);

/// musixvid's look: translucent dark panels, soft rounded corners, one accent
/// colour, larger text and roomy, big controls. WHY: the default egui theme
/// is small and grey; a musician should be able to read and grab things at a
/// glance over a moving picture.
pub fn theme(ctx: &egui::Context) {
    use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Vec2};
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.text_styles = [
        (TextStyle::Heading, FontId::new(20.0, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(15.5, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(15.5, FontFamily::Proportional)),
        (TextStyle::Small, FontId::new(12.5, FontFamily::Proportional)),
        (TextStyle::Monospace, FontId::new(14.0, FontFamily::Monospace)),
    ]
    .into();
    let s = &mut style.spacing;
    s.item_spacing = Vec2::new(10.0, 9.0);
    s.button_padding = Vec2::new(12.0, 6.0);
    s.window_margin = Margin::same(14);
    s.menu_margin = Margin::same(10);
    s.interact_size = Vec2::new(40.0, 28.0);
    s.slider_width = 210.0;
    s.slider_rail_height = 6.0;
    s.combo_width = 120.0;

    let v = &mut style.visuals;
    let round = CornerRadius::same(10);
    let panel = Color32::from_rgba_unmultiplied(18, 20, 26, 225);
    v.dark_mode = true;
    v.window_fill = panel;
    v.panel_fill = panel;
    v.extreme_bg_color = Color32::from_rgba_unmultiplied(8, 9, 12, 200);
    v.faint_bg_color = Color32::from_rgba_unmultiplied(255, 255, 255, 8);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = round;
    v.window_stroke = Stroke::new(1.0, Color32::from_white_alpha(28));
    v.window_shadow = egui::Shadow { offset: [0, 6], blur: 24, spread: 0, color: Color32::from_black_alpha(110) };
    v.popup_shadow = v.window_shadow;
    v.selection.bg_fill = ACCENT.gamma_multiply(0.55);
    v.selection.stroke = Stroke::new(1.5, ACCENT);
    v.hyperlink_color = ACCENT;
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    let text = Color32::from_gray(225);
    let w = &mut v.widgets;
    for (wv, fill, stroke) in [
        (&mut w.noninteractive, Color32::TRANSPARENT, Color32::from_white_alpha(20)),
        (&mut w.inactive, Color32::from_white_alpha(18), Color32::TRANSPARENT),
        (&mut w.hovered, Color32::from_white_alpha(34), Color32::from_white_alpha(60)),
        (&mut w.active, Color32::from_white_alpha(48), ACCENT),
        (&mut w.open, Color32::from_white_alpha(34), Color32::from_white_alpha(40)),
    ] {
        wv.corner_radius = round;
        wv.bg_fill = fill;
        wv.weak_bg_fill = fill;
        wv.bg_stroke = Stroke::new(1.0, stroke);
        wv.fg_stroke.color = text;
        wv.expansion = 0.0;
    }
    w.noninteractive.fg_stroke.color = Color32::from_gray(190);
    w.hovered.fg_stroke.color = Color32::WHITE;
    w.active.fg_stroke.color = Color32::WHITE;
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
    ctx.set_theme(egui::Theme::Dark);
}

#[cfg(test)]
mod tests {
    #[test]
    fn theme_builds() {
        let ctx = egui::Context::default();
        super::theme(&ctx);
        let style = ctx.style_of(egui::Theme::Dark);
        assert_eq!(style.visuals.selection.stroke.color, super::ACCENT);
        assert!(style.text_styles[&egui::TextStyle::Body].size >= 15.0);
    }
}
