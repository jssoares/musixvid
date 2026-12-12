//! Camera and depth cues for the 3D particle scene.
//!
//! Scene space: origin at the centre, y up, z towards the viewer
//! (right-handed). With the default camera the short side of the output
//! spans -1..1 at z = 0, exactly the old flat 2D framing.

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Quat, Vec3, Vec4};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Projection {
    /// Flat look: things do not shrink with distance.
    Orthographic,
    /// Real 3D: far things are smaller, lines converge.
    Perspective,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub pos: Vec3,
    pub target: Vec3,
    /// Which way is "up" before roll is applied.
    pub up: Vec3,
    /// Extra rotation around the viewing direction, in degrees.
    pub roll: f32,
    /// Vertical field of view in degrees (perspective only).
    pub fov: f32,
    pub projection: Projection,
    /// Nothing closer than `near` or further than `far` is drawn.
    pub near: f32,
    pub far: f32,
    /// Orthographic only: multiplies the visible half-height (1.0 = the
    /// usual -1..1 box). Below 1 zooms in. Perspective zooms by moving `pos`.
    pub ortho_scale: f32,
}

impl Default for Camera {
    /// Orthographic, looking down -z at the origin: the old 2D view.
    fn default() -> Self {
        Camera {
            pos: Vec3::new(0.0, 0.0, 5.0),
            target: Vec3::ZERO,
            up: Vec3::Y,
            roll: 0.0,
            fov: 50.0,
            projection: Projection::Orthographic,
            near: 0.05,
            far: 20.0,
            ortho_scale: 1.0,
        }
    }
}

impl Camera {
    /// A perspective camera circling the origin. `angle` and `elevation` in
    /// degrees; angle 0 looks from +z (like the default view).
    pub fn orbit(radius: f32, angle: f32, elevation: f32, fov: f32) -> Camera {
        let (a, e) = (angle.to_radians(), elevation.to_radians());
        // Spherical -> cartesian: elevation lifts us above the z = 0 plane's
        // horizon (towards +y), angle walks around the y axis.
        let pos = Vec3::new(a.sin() * e.cos(), e.sin(), a.cos() * e.cos()) * radius;
        Camera { pos, fov, projection: Projection::Perspective, ..Camera::default() }
    }

    /// Distance from the camera to the point it looks at.
    pub fn focus_distance(&self) -> f32 {
        (self.target - self.pos).length()
    }

    /// World -> camera space. Moves the world so the camera sits at the
    /// origin looking down its own -z axis.
    pub fn view(&self) -> Mat4 {
        let forward = (self.target - self.pos).normalize_or(Vec3::NEG_Z);
        // Roll = turn the up vector around the viewing direction.
        let up = Quat::from_axis_angle(forward, self.roll.to_radians()) * self.up;
        look_at(self.pos, forward, up)
    }

    /// Camera space -> clip space (what the GPU rasterises). `aspect` is
    /// width / height of the output.
    pub fn projection(&self, aspect: f32) -> Mat4 {
        match self.projection {
            Projection::Orthographic => {
                // Half the visible height at any depth. Landscape: 1, so y
                // spans -1..1. Portrait: widen so x (the short side) spans -1..1.
                let half_h = if aspect >= 1.0 { 1.0 } else { 1.0 / aspect };
                // Guard against 0/negative from a bad binding.
                let half_h = half_h * self.ortho_scale.max(0.01);
                let half_w = half_h * aspect;
                orthographic(half_w, half_h, self.near, self.far)
            }
            Projection::Perspective => {
                // Same idea for portrait: keep the short side's angle = fov.
                let fov_y = if aspect >= 1.0 {
                    self.fov.to_radians()
                } else {
                    2.0 * ((self.fov.to_radians() * 0.5).tan() / aspect).atan()
                };
                perspective(fov_y, aspect, self.near, self.far)
            }
        }
    }

    /// Both in one: world -> clip. Applied right to left (view first).
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        self.projection(aspect) * self.view()
    }
}

/// Where a scene point lands on screen, in pixels from the top-left of a
/// `size` = `[width, height]` area. None if it is behind the camera.
/// WHY: to click things in the scene we need to know where they are drawn;
/// this is the same maths the GPU does (world -> clip -> screen).
pub fn project_to_screen(view_proj: Mat4, p: Vec3, size: [f32; 2]) -> Option<[f32; 2]> {
    let clip = view_proj * p.extend(1.0);
    if clip.w <= 1e-6 {
        return None;
    }
    // Divide by w ("perspective divide"): -1..1 across the screen.
    let (x, y) = (clip.x / clip.w, clip.y / clip.w);
    // Screen y grows downwards, clip y grows upwards: flip it.
    Some([(x * 0.5 + 0.5) * size[0], (0.5 - y * 0.5) * size[1]])
}

// The three classic matrices, written out so the maths is visible.
// glam matrices are built from *columns*; wgpu wants clip depth in 0..1.

/// View matrix: rotate + move the world so the camera ends up at the origin
/// looking down -z, with `up` pointing to +y.
fn look_at(eye: Vec3, forward: Vec3, up: Vec3) -> Mat4 {
    // Three perpendicular unit vectors describing the camera:
    let right = forward.cross(up).normalize_or(Vec3::X);
    let true_up = right.cross(forward);
    // Rows of the rotation are those vectors (forward flipped, because the
    // camera looks down its -z); the last column undoes the camera position.
    Mat4::from_cols(
        Vec4::new(right.x, true_up.x, -forward.x, 0.0),
        Vec4::new(right.y, true_up.y, -forward.y, 0.0),
        Vec4::new(right.z, true_up.z, -forward.z, 0.0),
        Vec4::new(-right.dot(eye), -true_up.dot(eye), forward.dot(eye), 1.0),
    )
}

/// Orthographic: a box of +-half_w by +-half_h is squashed to the -1..1
/// screen; depth -near..-far (camera space) maps to 0..1. w stays 1, so
/// distance never changes size.
fn orthographic(half_w: f32, half_h: f32, near: f32, far: f32) -> Mat4 {
    let r = 1.0 / (near - far);
    Mat4::from_cols(
        Vec4::new(1.0 / half_w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 1.0 / half_h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, 0.0),
        Vec4::new(0.0, 0.0, r * near, 1.0),
    )
}

/// Perspective: the GPU later divides x and y by w, and we set w = distance
/// in front of the camera (-z), so twice as far = half as big. `h` scales y
/// so the edge of the field of view lands on +-1. Depth -near..-far again
/// ends up as 0..1 after the divide.
fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let h = 1.0 / (fov_y * 0.5).tan();
    let r = far / (near - far);
    Mat4::from_cols(
        Vec4::new(h / aspect, 0.0, 0.0, 0.0),
        Vec4::new(0.0, h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, -1.0),
        Vec4::new(0.0, 0.0, r * near, 0.0),
    )
}

/// Depth cues, plain values the scene file (or code) can set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthParams {
    /// Exponential fog per scene unit *behind the camera target*. 0 = off.
    pub fog_density: f32,
    /// Linear RGB colour that far particles fade towards.
    pub fog_color: [f32; 3],
    /// Perspective only: far particles are drawn smaller.
    pub size_attenuation: bool,
    /// `world:` saddle bend: strength (0 = flat), radius, axis angle (degrees).
    pub bend: f32,
    pub bend_radius: f32,
    pub bend_angle: f32,
}

impl Default for DepthParams {
    fn default() -> Self {
        DepthParams { fog_density: 0.0, fog_color: [0.0; 3], size_attenuation: true, bend: 0.0, bend_radius: 100.0, bend_angle: 0.0 }
    }
}

/// GPU copy of camera + depth settings. Must match `struct View` in
/// particles.wgsl byte for byte (checked by a test in shaders.rs).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct ViewUniform {
    pub view_proj: [[f32; 4]; 4],
    /// xyz = camera position, w unused.
    pub cam_pos: [f32; 4],
    /// xyz = unit viewing direction, w = focus distance (camera -> target).
    pub cam_forward: [f32; 4],
    /// rgb = fog colour, a unused.
    pub fog_color: [f32; 4],
    pub fog_density: f32,
    /// How many clip-space y units one scene unit covers at clip w = 1
    /// (element [1][1] of the projection matrix).
    pub proj_scale: f32,
    /// The clip w used to size particles. Perspective with attenuation: the
    /// particle's own w (signalled by 0 here). Otherwise a fixed value, so
    /// every particle gets the size it would have at the target.
    pub size_ref_w: f32,
    /// `lattice.core`: how many black-hole cores `cores` holds (0 = none).
    pub core_count: f32,
    /// `world.bend` (the saddle): x = bend / (2 radius) (0 = flat), yz = the
    /// unit axis that bends up (world xy), w = `lattice.core.fade_grid`
    /// (grid lines fade out over this share of a core's radius outside it;
    /// 0 = off). Shaders add
    /// x * (a^2 - b^2) to z, (a, b) = offset from the camera along / across yz.
    pub bend: [f32; 4],
    /// `lattice.core`: three rows per black-hole core: [xyz = centre (already
    /// bent by `world.bend`), w = radius], [rgb = photon ring colour x
    /// brightness, w = glow width (share of the radius)], [rgb = glow colour
    /// x brightness x how fed (0 = no glow), w = spin sense (+ = counter-
    /// clockwise round +z) x lopsidedness]. Every pass tests what it draws
    /// against these.
    pub cores: [[f32; 4]; 3 * MAX_CORES],
}

/// Most black-hole cores drawn (one per sink the grid sees).
pub const MAX_CORES: usize = 8;

impl ViewUniform {
    pub fn new(camera: &Camera, depth: &DepthParams, aspect: f32) -> ViewUniform {
        let proj = camera.projection(aspect);
        let forward = (camera.target - camera.pos).normalize_or(Vec3::NEG_Z);
        let size_ref_w = match camera.projection {
            // Orthographic clip w is always 1: sizes never change with depth.
            Projection::Orthographic => 1.0,
            Projection::Perspective if depth.size_attenuation => 0.0,
            // Perspective clip w = distance along the view direction, so
            // using the target's distance freezes everyone at "target size".
            Projection::Perspective => camera.focus_distance(),
        };
        ViewUniform {
            view_proj: (proj * camera.view()).to_cols_array_2d(),
            cam_pos: camera.pos.extend(0.0).to_array(),
            cam_forward: forward.extend(camera.focus_distance()).to_array(),
            fog_color: [depth.fog_color[0], depth.fog_color[1], depth.fog_color[2], 0.0],
            fog_density: depth.fog_density,
            proj_scale: proj.y_axis.y,
            size_ref_w,
            core_count: 0.0,
            cores: [[0.0; 4]; 3 * MAX_CORES],
            bend: {
                let k = if depth.bend > 0.0 && depth.bend_radius > 1e-3 { depth.bend / (2.0 * depth.bend_radius) } else { 0.0 };
                let (s, c) = depth.bend_angle.to_radians().sin_cos();
                [k, s, c, 0.0]
            },
        }
    }

    /// Add one black-hole core (`lattice.core`): `centre` in world space
    /// (unbent), `radius` in scene units, `ring` = photon ring colour x
    /// brightness, `glow` = [rgb glow colour x brightness x fed, spin x
    /// lopsided, width] (all 0 = no glow). Ignored past `MAX_CORES`.
    pub fn add_core(&mut self, centre: Vec3, radius: f32, ring: [f32; 3], glow: [f32; 5]) {
        let k = self.core_count as usize;
        if k >= MAX_CORES || radius <= 0.0 {
            return;
        }
        // `world.bend`, as the shaders' bend(): z rises with the saddle.
        let mut c = centre;
        let [b, ax, ay, _] = self.bend;
        if b != 0.0 {
            let dx = c.x - self.cam_pos[0];
            let dy = c.y - self.cam_pos[1];
            let a = dx * ax + dy * ay;
            let q = dx * ay - dy * ax;
            c.z += b * (a * a - q * q);
        }
        self.cores[3 * k] = [c.x, c.y, c.z, radius];
        self.cores[3 * k + 1] = [ring[0], ring[1], ring[2], glow[4]];
        self.cores[3 * k + 2] = [glow[0], glow[1], glow[2], glow[3]];
        self.core_count = (k + 1) as f32;
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn projection_to_screen_centre_and_sides() {
        let size = [800.0, 600.0];
        for cam in [Camera::default(), Camera { projection: Projection::Perspective, ..Camera::default() }] {
            let vp = cam.view_proj(800.0 / 600.0);
            // The point the camera looks at lands in the middle of the screen.
            let c = project_to_screen(vp, cam.target, size).unwrap();
            assert!((c[0] - 400.0).abs() < 0.5 && (c[1] - 300.0).abs() < 0.5, "{c:?}");
            // Up in the scene is up on screen; right is right.
            let up = project_to_screen(vp, cam.target + Vec3::Y * 0.5, size).unwrap();
            let right = project_to_screen(vp, cam.target + Vec3::X * 0.5, size).unwrap();
            assert!(up[1] < 300.0 && right[0] > 400.0);
        }
    }
    use super::*;

    fn ndc(m: Mat4, p: Vec3) -> Vec3 {
        let c = m * Vec4::new(p.x, p.y, p.z, 1.0);
        c.truncate() / c.w
    }

    #[test]
    fn default_camera_matches_old_2d_framing() {
        // Old shader: clip = (x / aspect, y). The default camera must agree.
        let aspect = 16.0 / 9.0;
        let m = Camera::default().view_proj(aspect);
        for p in [Vec3::new(0.3, -0.7, 0.0), Vec3::new(-1.7, 1.0, 0.0), Vec3::ZERO] {
            let n = ndc(m, p);
            assert!((n.x - p.x / aspect).abs() < 1e-5 && (n.y - p.y).abs() < 1e-5, "{p} -> {n}");
            assert!((0.0..=1.0).contains(&n.z));
        }
        let u = ViewUniform::new(&Camera::default(), &DepthParams::default(), aspect);
        assert!((u.proj_scale - 1.0).abs() < 1e-6);
    }

    #[test]
    fn short_side_spans_minus_one_to_one_in_both_orientations() {
        for (aspect, edge) in [(16.0 / 9.0, Vec3::new(0.0, 1.0, 0.0)), (9.0 / 16.0, Vec3::new(1.0, 0.0, 0.0))] {
            // Orthographic: the point at +1 on the short side hits the screen edge.
            let n = ndc(Camera::default().view_proj(aspect), edge);
            assert!((n.x.max(n.y) - 1.0).abs() < 1e-5, "aspect {aspect}: {n}");
            // Perspective: fov is the angle across the short side, so a point
            // at the target distance * tan(fov / 2) on that side hits the edge.
            let cam = Camera::orbit(3.0, 0.0, 0.0, 50.0);
            let half = 3.0 * 25f32.to_radians().tan();
            let n = ndc(cam.view_proj(aspect), edge * half);
            assert!((n.x.max(n.y) - 1.0).abs() < 1e-4, "aspect {aspect}: {n}");
        }
    }

    #[test]
    fn perspective_shrinks_far_things() {
        let m = Camera::orbit(3.0, 0.0, 0.0, 50.0).view_proj(1.0);
        let near = ndc(m, Vec3::new(0.5, 0.0, 1.0)).x;
        let far = ndc(m, Vec3::new(0.5, 0.0, -1.0)).x;
        assert!(near > far && far > 0.0);
    }

    #[test]
    fn roll_rotates_the_picture() {
        let cam = Camera { roll: 90.0, ..Camera::default() };
        let n = ndc(cam.view_proj(1.0), Vec3::new(0.0, 0.5, 0.0));
        assert!(n.y.abs() < 1e-5 && (n.x.abs() - 0.5).abs() < 1e-5);
    }

    /// A landscape (height = z) seen from low down, target swung sideways
    /// into a bend: with up = Z the horizon stays level (the camera's right
    /// vector has no height); with the old fixed up = Y it would tilt.
    #[test]
    fn z_up_keeps_the_horizon_level_when_steering() {
        let right_of = |up: Vec3| {
            let cam = Camera { pos: Vec3::new(0.0, -2.0, 0.3), target: Vec3::new(1.5, 2.0, 0.0), up, ..Camera::default() };
            // Row 0 of the view matrix = the camera's right vector in world space.
            cam.view().row(0).truncate()
        };
        assert!(right_of(Vec3::Z).z.abs() < 1e-6, "level with up = Z");
        assert!(right_of(Vec3::Y).z.abs() > 0.1, "up = Y tilts this view");
    }
}
