//! Keyboard and mouse routing: window events, fly camera, picking things
//! with the mouse, and pixel <-> scene coordinate helpers.

// `use super::*` pulls in everything app/mod.rs imports, so each file
// here can name Engine, Gpu, SceneState, ... without repeating the list.
use super::*;

impl Engine {
    /// Drags and drops seen through our own Wayland drag-and-drop code,
    /// handled exactly like winit's HoveredFile/DroppedFile events below.
    #[cfg(target_os = "linux")]
    pub(super) fn poll_wayland_drop(&mut self) {
        use crate::wayland_drop::{DropEvent, WaylandDrop};
        // Set it up once its start time has come. Earlier would be too soon:
        // egui's clipboard makes its own data device on a background thread
        // just after the window opens, and GNOME sends drops only to the
        // newest data device, so ours must be made after that one.
        if let Some(at) = self.wayland_drop_at
            && Instant::now() >= at
        {
            self.wayland_drop_at = None;
            // Only does something when the window really is a Wayland window.
            self.wayland_drop = WaylandDrop::new(&*self.outputs[0].window);
        }
        let Some(wayland_drop) = &mut self.wayland_drop else { return };
        for event in wayland_drop.poll() {
            match event {
                DropEvent::Hover => {
                    println!("track: files are being dragged over the window");
                    self.open_track.hovering = true;
                }
                DropEvent::Cancel => self.open_track.hovering = false,
                DropEvent::File(path) => {
                    println!("track: file dropped: {}", path.display());
                    self.open_track.drop_file(path);
                }
            }
        }
    }

    /// Quit, unless there are unsaved changes: then warn first, and quit
    /// only if Esc (or the close button) is pressed again within 2 seconds.
    fn try_quit(&mut self, event_loop: &ActiveEventLoop) {
        let asked_just_now = self.quit_asked_at.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
        if !self.overlay.inspector.unsaved() || asked_just_now {
            return event_loop.exit();
        }
        self.quit_asked_at = Some(Instant::now());
        let msg = "You have unsaved changes. Press Esc again to quit without saving, or Ctrl+S to save.";
        println!("{msg}");
        self.overlay.inspector.message = Some(msg.into());
        // Show the panels so the warning (and the Save button) can be seen.
        self.overlay.visible = true;
    }

    pub(super) fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(index) = self.outputs.iter().position(|o| o.window.id() == id) else {
            return;
        };
        // Global hotkeys come before the overlay: egui would otherwise swallow
        // SPACE (it "presses" a focused button) and TAB (it moves focus).
        // But while typing in a field, leave every key to the field (Esc
        // then just stops editing it).
        let typing = index == 0 && self.overlay.typing();
        if !typing
            && let WindowEvent::KeyboardInput {
            event: KeyEvent { logical_key, state: ElementState::Pressed, repeat: false, .. },
            ..
        } = &event
        {
            match logical_key {
                Key::Named(NamedKey::Escape) => return self.try_quit(event_loop),
                Key::Named(NamedKey::Space) => {
                    // At the end of the track, Space plays it again from the top.
                    if self.playback.finished() {
                        self.seek(0.0);
                    }
                    return self.playback.toggle();
                }
                Key::Named(NamedKey::Tab) => {
                    self.overlay.visible = !self.overlay.visible;
                    return;
                }
                _ => {}
            }
        }
        // Cursor, Shift and button releases are tracked even when egui
        // takes them, so a drag never gets "stuck" over a card.
        if index == 0 {
            match &event {
                WindowEvent::CursorMoved { position, .. } => self.cursor_moved([position.x as f32, position.y as f32]),
                WindowEvent::ModifiersChanged(m) => self.shift = m.state().shift_key(),
                WindowEvent::MouseInput { state: ElementState::Released, .. } => self.drag = None,
                // Open track: a file dragged over / dropped on the window.
                WindowEvent::HoveredFile(path) => {
                    if !self.open_track.hovering {
                        println!("track: a file is being dragged over the window: {}", path.display());
                    }
                    self.open_track.hovering = true;
                }
                WindowEvent::HoveredFileCancelled => self.open_track.hovering = false,
                WindowEvent::DroppedFile(path) => {
                    println!("track: file dropped: {}", path.display());
                    self.open_track.drop_file(path.clone());
                }
                _ => {}
            }
        }
        // Paste on Wayland: our data device (made after egui's, so drops
        // reach us) now gets the clipboard news instead of egui's, so we
        // fetch the text and hand it to egui ourselves. If we have none (the
        // clipboard hasn't changed since we started), egui's own paste below
        // still knows what was copied before, so let it handle the key.
        #[cfg(target_os = "linux")]
        if index == 0
            && self.overlay.visible
            && self.overlay.is_paste_key(&event)
            && let Some(wayland_drop) = &mut self.wayland_drop
            && let Some(text) = wayland_drop.paste_text()
        {
            if !self.overlay.paste(text) {
                println!("paste: nothing to paste into (click a number field to edit it first)");
            }
            return;
        }
        // The overlay lives on the primary output (index 0).
        if index == 0 && self.overlay.on_event(&self.outputs[0].window, &event) {
            return;
        }
        if index == 0 {
            self.fly_event(&event);
        }
        match event {
            WindowEvent::CloseRequested => self.try_quit(event_loop),
            WindowEvent::Resized(size) => {
                self.outputs[index].resize(&self.gpu.device, size.width, size.height);
                if index == 0 {
                    self.rebuild_scene_targets();
                }
            }
            WindowEvent::RedrawRequested if index == 0 => {
                self.frame();
                if self.bench_step() {
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    /// Mouse and keys that steer the camera. Called only for events the
    /// overlay did not take, so wheel/drags over a card never move the view.
    pub(super) fn fly_event(&mut self, event: &WindowEvent) {
        match event {
            WindowEvent::MouseWheel { delta, .. } => {
                // One wheel notch ~ 1 line; touchpads report pixels instead.
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => *y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                // Up = in. Exponential so each notch zooms by the same ratio.
                self.fly.zoom(self.ndc(self.cursor), 0.85f32.powf(lines));
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button, .. } => {
                let kind = match button {
                    MouseButton::Right if self.shift => Some(Drag::Orbit),
                    MouseButton::Right => Some(Drag::Pan),
                    MouseButton::Middle => Some(Drag::Orbit),
                    MouseButton::Left => {
                        self.left_press();
                        None
                    }
                    _ => None,
                };
                if let Some(kind) = kind {
                    self.drag = Some(kind);
                }
            }
            WindowEvent::KeyboardInput { event: KeyEvent { logical_key, state: ElementState::Pressed, .. }, .. } => {
                let centre = glam::Vec2::ZERO;
                let step = 0.1;
                match logical_key {
                    Key::Character(c) if c == "+" || c == "=" => self.fly.zoom(centre, 0.85),
                    Key::Character(c) if c == "-" => self.fly.zoom(centre, 1.0 / 0.85),
                    // Plain ←/→/Home move through the track; with Shift
                    // they steer the camera instead.
                    Key::Named(NamedKey::ArrowLeft) if !self.shift => self.seek(self.playback.time() - 5.0),
                    Key::Named(NamedKey::ArrowRight) if !self.shift => self.seek(self.playback.time() + 5.0),
                    Key::Named(NamedKey::Home) if !self.shift => self.seek(0.0),
                    // End: the last 40 s, to see how a scene finishes.
                    Key::Named(NamedKey::End) if !self.shift => self.seek(self.playback.duration() - 40.0),
                    Key::Named(NamedKey::ArrowLeft) => self.fly.pan(centre, glam::Vec2::new(step, 0.0)),
                    Key::Named(NamedKey::ArrowRight) => self.fly.pan(centre, glam::Vec2::new(-step, 0.0)),
                    Key::Named(NamedKey::ArrowUp) => self.fly.pan(centre, glam::Vec2::new(0.0, -step)),
                    Key::Named(NamedKey::ArrowDown) => self.fly.pan(centre, glam::Vec2::new(0.0, step)),
                    Key::Named(NamedKey::Home) => self.fly.release(),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// A double-click on empty space (no marker near) releases the camera.
    /// Single left clicks stay with the cards.
    pub(super) fn left_press(&mut self) {
        let now = Instant::now();
        let pos = self.cursor;
        let double = self.last_press.is_some_and(|(t, p)| {
            now - t < Duration::from_millis(400) && (p[0] - pos[0]).hypot(p[1] - pos[1]) < 8.0
        });
        self.last_press = (!double).then_some((now, pos));
        if double {
            // Markers are in egui points; the cursor is in physical pixels.
            let scale = self.outputs[0].window.scale_factor() as f32;
            let at = [pos[0] / scale, pos[1] / scale];
            if nearest(&self.last_markers, at, PICK_RADIUS).is_none() {
                self.fly.release();
            }
        }
    }

    /// Cursor moved: track it and, while dragging, pan or orbit.
    pub(super) fn cursor_moved(&mut self, to: [f32; 2]) {
        let from = std::mem::replace(&mut self.cursor, to);
        match self.drag {
            Some(Drag::Pan) => self.fly.pan(self.ndc(from), self.ndc(to)),
            Some(Drag::Orbit) => {
                // About half a turn across the window.
                let (_, wh) = self.outputs[0].size();
                let per_px = std::f32::consts::PI / wh.max(1) as f32;
                self.fly.orbit(-(to[0] - from[0]) * per_px, (to[1] - from[1]) * per_px);
            }
            None => {}
        }
    }

    /// Where each clickable thing is drawn on the primary window, in egui
    /// points, using the same camera matrices as this frame's render.
    /// Where the scene is drawn in the window, in physical pixels:
    /// `[x, y, width, height]`.
    pub(super) fn scene_rect(&self, aspect: f32) -> [f32; 4] {
        let (ww, wh) = self.outputs[0].size();
        // The scene fills the window, except beside the Advanced panel.
        match self.overlay.scene_area {
            Some(area) if self.overlay.visible && self.overlay.cards.advanced => {
                contain_rect(clamp_area(area, ww as f32, wh as f32), aspect)
            }
            _ => [0.0, 0.0, ww as f32, wh as f32],
        }
    }

    /// A window pixel -> -1..1 across the scene, y up (what `fly` wants).
    pub(super) fn ndc(&self, px: [f32; 2]) -> glam::Vec2 {
        let (aspect, _) = output_aspect(self.scene.width, self.scene.height);
        let r = self.scene_rect(aspect);
        glam::Vec2::new(
            (px[0] - r[0]) / r[2].max(1.0) * 2.0 - 1.0,
            1.0 - (px[1] - r[1]) / r[3].max(1.0) * 2.0,
        )
    }
}
