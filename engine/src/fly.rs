//! The user's own camera ("fly mode"), like a VJ steering the view live.
//!
//! The scene file authors a camera (plus `camera.follow`); when the person
//! zooms, pans or orbits, their camera takes over and the automatic one is
//! ignored until they release it (Home / double-click), when we ease back.
//!
//! WHY pure functions: every move takes a `Camera` and returns a new one,
//! so the maths can be tested without a window or a GPU.

use glam::{Mat4, Quat, Vec2, Vec3};

use crate::camera::{Camera, Projection};

/// Seconds to glide back to the automatic camera after a release.
pub const RELEASE_SECS: f32 = 1.0;
/// Time constant (s) for easing the shown camera towards the user's goal.
const EASE_TAU: f32 = 0.12;
/// Never dolly closer than this to the focus point (avoids flipping through it).
const MIN_DISTANCE: f32 = 0.05;
/// Orthographic zoom limits (multiplier of the -1..1 box).
const MIN_ORTHO: f32 = 0.01;
const MAX_ORTHO: f32 = 50.0;

/// A ray from the camera through a screen point. `ndc` is -1..1 across the
/// view, y up (like the GPU's clip space).
pub fn ray(cam: &Camera, aspect: f32, ndc: Vec2) -> (Vec3, Vec3) {
    // Undo world -> clip: the same screen point at the near (z=0) and far
    // (z=1) planes gives two world points on the ray.
    let inv: Mat4 = cam.view_proj(aspect).inverse();
    let near = inv.project_point3(ndc.extend(0.0));
    let far = inv.project_point3(ndc.extend(1.0));
    (near, (far - near).normalize_or(Vec3::NEG_Z))
}

/// Where the cursor ray hits the "focus plane": the plane through the
/// target that faces the camera. That is the depth the user is looking at.
pub fn focus_point(cam: &Camera, aspect: f32, ndc: Vec2) -> Vec3 {
    let forward = (cam.target - cam.pos).normalize_or(Vec3::NEG_Z);
    let (origin, dir) = ray(cam, aspect, ndc);
    let denom = dir.dot(forward);
    if denom.abs() < 1e-6 {
        return cam.target;
    }
    let t = (cam.target - origin).dot(forward) / denom;
    origin + dir * t
}

/// Zoom towards the point under the cursor. `factor` < 1 zooms in.
pub fn zoom_at(cam: &Camera, aspect: f32, ndc: Vec2, factor: f32) -> Camera {
    let p = focus_point(cam, aspect, ndc);
    let mut c = *cam;
    match cam.projection {
        Projection::Perspective => {
            // Shrink the whole camera rig towards P (a "homothety"): the
            // direction from the eye to P does not change, so P stays put on
            // screen while everything around it grows.
            let dist = cam.focus_distance();
            let f = factor.max(MIN_DISTANCE / dist.max(1e-6));
            c.pos = p + (cam.pos - p) * f;
            c.target = p + (cam.target - p) * f;
            // Keep the far plane behind the scene when we back away.
            c.far = cam.far.max(c.focus_distance() * 4.0);
        }
        Projection::Orthographic => {
            // Orthographic has no depth to dolly through: slide sideways
            // towards P and shrink the view box by the same factor.
            let s = (cam.ortho_scale * factor).clamp(MIN_ORTHO, MAX_ORTHO);
            let f = s / cam.ortho_scale.max(1e-6);
            let shift = (p - cam.target) * (1.0 - f);
            c.pos += shift;
            c.target += shift;
            c.ortho_scale = s;
        }
    }
    c
}

/// Drag the scene so the focus-plane point under `from` ends up under `to`.
pub fn pan(cam: &Camera, aspect: f32, from: Vec2, to: Vec2) -> Camera {
    let shift = focus_point(cam, aspect, from) - focus_point(cam, aspect, to);
    Camera { pos: cam.pos + shift, target: cam.target + shift, ..*cam }
}

/// Swing the camera around its target. Angles in radians: `yaw` turns
/// around the up axis, `pitch` tilts over the top.
pub fn orbit(cam: &Camera, yaw: f32, pitch: f32) -> Camera {
    let up = cam.up.normalize_or(Vec3::Y);
    let offset = cam.pos - cam.target;
    let right = offset.cross(up).normalize_or(Vec3::X);
    // Stop just short of straight above/below: there "up" would be
    // undefined and the view would spin.
    // Positive pitch turns the offset towards `up`, shrinking this angle.
    let angle = offset.angle_between(up);
    if !angle.is_finite() {
        return *cam;
    }
    let pitch = pitch.clamp(angle - std::f32::consts::PI + 0.05, angle - 0.05);
    let turn = Quat::from_axis_angle(up, yaw) * Quat::from_axis_angle(right, pitch);
    Camera { pos: cam.target + turn * offset, ..*cam }
}

/// Mix two cameras (t = 0: `a`, t = 1: `b`). Projection comes from `b`.
pub fn blend(a: &Camera, b: &Camera, t: f32) -> Camera {
    let t = t.clamp(0.0, 1.0);
    if t >= 1.0 {
        // All the way: exactly `b` (with the wrapped roll below, the mix
        // could end a whole turn away from b's roll number).
        return Camera { far: a.far.max(b.far), ..*b };
    }
    let target = a.target.lerp(b.target, t);
    // WHY swing instead of a straight line: when the two cameras look from
    // very different sides, a straight line from one position to the other
    // passes close to (or through) the target. Instead the direction from
    // the target turns round it and the distance changes smoothly.
    let (off_a, off_b) = (a.pos - a.target, b.pos - b.target);
    let (dir_a, dir_b) = (off_a.normalize_or_zero(), off_b.normalize_or_zero());
    let pos = if dir_a == Vec3::ZERO || dir_b == Vec3::ZERO {
        a.pos.lerp(b.pos, t)
    } else {
        let turn = Quat::IDENTITY.slerp(Quat::from_rotation_arc(dir_a, dir_b), t);
        target + turn * dir_a * (off_a.length() + (off_b.length() - off_a.length()) * t)
    };
    // WHY wrap: the automatic camera's spin roll keeps growing (0, 360,
    // 720...), so a plain mix would turn through whole rolls. Take the
    // short way round instead (never more than half a turn); a roll of
    // 720 looks exactly like 0, so the end result is the same picture.
    let roll_diff = (b.roll - a.roll + 180.0).rem_euclid(360.0) - 180.0;
    Camera {
        pos,
        target,
        roll: a.roll + roll_diff * t,
        fov: a.fov + (b.fov - a.fov) * t,
        ortho_scale: a.ortho_scale + (b.ortho_scale - a.ortho_scale) * t,
        far: a.far.max(b.far),
        ..*b
    }
}

/// Release progress (seconds since release) -> blend weight, eased so the
/// glide starts and ends gently ("smoothstep").
pub fn release_weight(elapsed: f32) -> f32 {
    let x = (elapsed / RELEASE_SECS).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The live fly state the app keeps between frames.
#[derive(Default)]
pub struct Fly {
    /// Where the user wants the camera (None: automatic camera).
    goal: Option<Camera>,
    /// What is drawn while manual; eases towards `goal` for smooth moves.
    shown: Option<Camera>,
    /// After a release: the camera we left from and seconds since.
    release: Option<(Camera, f32)>,
    /// The camera drawn last frame and its aspect: new moves start there.
    last: Camera,
    aspect: f32,
}

impl Fly {
    /// True while the user's camera is in charge (follow is ignored).
    pub fn is_manual(&self) -> bool {
        self.goal.is_some()
    }

    /// The camera to render this frame, given the automatic one.
    pub fn camera(&mut self, auto: Camera, dt: f32, aspect: f32) -> Camera {
        self.aspect = aspect;
        let cam = if let (Some(goal), Some(shown)) = (self.goal, self.shown) {
            // Frame-rate independent easing (same formula as camera.follow).
            let k = 1.0 - (-dt / EASE_TAU).exp();
            let next = blend(&shown, &goal, k);
            self.shown = Some(next);
            next
        } else if let Some((from, elapsed)) = self.release {
            let elapsed = elapsed + dt;
            self.release = (elapsed < RELEASE_SECS).then_some((from, elapsed));
            blend(&from, &auto, release_weight(elapsed))
        } else {
            auto
        };
        self.last = cam;
        cam
    }

    /// Start (or continue) manual control from what is on screen now.
    fn goal_mut(&mut self) -> &mut Camera {
        if self.goal.is_none() {
            self.release = None;
            self.shown = Some(self.last);
        }
        self.goal.get_or_insert(self.last)
    }

    pub fn zoom(&mut self, ndc: Vec2, factor: f32) {
        let aspect = self.aspect.max(1e-3);
        let g = self.goal_mut();
        *g = zoom_at(g, aspect, ndc, factor);
    }

    pub fn pan(&mut self, from: Vec2, to: Vec2) {
        let aspect = self.aspect.max(1e-3);
        let g = self.goal_mut();
        *g = pan(g, aspect, from, to);
    }

    pub fn orbit(&mut self, yaw: f32, pitch: f32) {
        let g = self.goal_mut();
        *g = orbit(g, yaw, pitch);
    }

    /// Hand the camera back to the scene, gliding from where we are.
    pub fn release(&mut self) {
        if self.goal.take().is_some() {
            self.shown = None;
            self.release = Some((self.last, 0.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(cam: &Camera, aspect: f32, p: Vec3) -> Vec2 {
        let v = cam.view_proj(aspect).project_point3(p);
        Vec2::new(v.x, v.y)
    }

    fn cams() -> [Camera; 2] {
        let persp = Camera::orbit(4.0, 30.0, 20.0, 50.0);
        [persp, Camera::default()]
    }

    #[test]
    fn zoom_keeps_point_under_cursor() {
        let aspect = 16.0 / 9.0;
        for cam in cams() {
            let ndc = Vec2::new(0.4, -0.3);
            let p = focus_point(&cam, aspect, ndc);
            for factor in [0.5, 0.8, 1.5] {
                let z = zoom_at(&cam, aspect, ndc, factor);
                assert!(screen(&z, aspect, p).distance(ndc) < 1e-3, "{:?} {factor}", cam.projection);
            }
        }
        // And it really zooms: the view box / distance shrinks.
        let [persp, ortho] = cams();
        assert!(zoom_at(&persp, aspect, Vec2::ZERO, 0.5).focus_distance() < persp.focus_distance());
        assert!(zoom_at(&ortho, aspect, Vec2::ZERO, 0.5).ortho_scale < ortho.ortho_scale);
    }

    #[test]
    fn pan_drags_the_point_with_the_mouse() {
        let aspect = 1.5;
        for cam in cams() {
            let (from, to) = (Vec2::new(-0.2, 0.1), Vec2::new(0.3, -0.4));
            let p = focus_point(&cam, aspect, from);
            let moved = pan(&cam, aspect, from, to);
            assert!(screen(&moved, aspect, p).distance(to) < 1e-3);
            // Panning moves, it does not turn.
            assert!((moved.target - moved.pos).distance(cam.target - cam.pos) < 1e-5);
        }
    }

    #[test]
    fn orbit_keeps_distance_and_target() {
        let [cam, _] = cams();
        let o = orbit(&cam, 0.7, 0.3);
        assert_eq!(o.target, cam.target);
        assert!((o.focus_distance() - cam.focus_distance()).abs() < 1e-4);
        assert!(o.pos.distance(cam.pos) > 0.1);
        // Pitching far over the top stops short of the pole.
        let top = orbit(&cam, 0.0, 10.0);
        assert!((top.pos - top.target).angle_between(Vec3::Y) > 0.04);
    }

    #[test]
    fn blend_takes_the_short_way_round() {
        let [a, _] = cams();
        // The automatic camera's spin has grown to 720 degrees: no full
        // rolls on the way back, just the small difference.
        let b = Camera { roll: 730.0, ..a };
        let a = Camera { roll: 5.0, ..a };
        let half = blend(&a, &b, 0.5);
        assert!((half.roll - 7.5).abs() < 1e-3, "{}", half.roll);
        // Cameras on opposite sides: the halfway point stays as far from
        // the target as they are, instead of passing through it.
        let behind = Camera { pos: a.target - (a.pos - a.target), ..a };
        let mid = blend(&a, &behind, 0.5);
        assert!((mid.focus_distance() - a.focus_distance()).abs() < 1e-3);
        assert_eq!(blend(&a, &b, 1.0), b);
    }

    #[test]
    fn release_eases_back_to_auto() {
        assert_eq!(release_weight(0.0), 0.0);
        assert_eq!(release_weight(RELEASE_SECS), 1.0);
        assert!(release_weight(0.1 * RELEASE_SECS) < 0.1); // gentle start
        let auto = Camera::default();
        let mut fly = Fly::default();
        fly.camera(auto, 0.016, 1.0);
        fly.zoom(Vec2::new(0.5, 0.5), 0.5);
        assert!(fly.is_manual());
        for _ in 0..120 {
            fly.camera(auto, 0.016, 1.0);
        }
        let manual = fly.camera(auto, 0.016, 1.0);
        assert!(manual.ortho_scale < 0.6);
        fly.release();
        assert!(!fly.is_manual());
        let halfway = fly.camera(auto, 0.5 * RELEASE_SECS, 1.0);
        assert!(halfway.ortho_scale > manual.ortho_scale && halfway.ortho_scale < 1.0);
        let done = fly.camera(auto, RELEASE_SECS, 1.0);
        assert_eq!(done, auto);
    }
}
