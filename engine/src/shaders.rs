//! WGSL loading with hot reload.
//!
//! Shaders are read from `engine/shaders/` on disk so you can edit them while
//! the engine runs. If the folder is missing (binary copied elsewhere) the
//! copies baked into the executable at compile time are used instead.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

pub struct Shaders {
    dir: PathBuf,
    // Kept alive only so it keeps watching; dropped = stops watching.
    _watcher: Option<RecommendedWatcher>,
    changes: Option<Receiver<()>>,
    /// True = ignore the files on disk and use the baked-in copies.
    embedded_only: bool,
}

impl Shaders {
    pub fn new() -> Shaders {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("shaders");
        let (tx, rx) = channel();
        // The watcher calls this closure on its own thread; a channel hands
        // the news over to the render loop.
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(event) = res
                && (event.kind.is_modify() || event.kind.is_create())
            {
                let _ = tx.send(());
            }
        });
        match watcher {
            Ok(mut w) if dir.is_dir() => match w.watch(&dir, RecursiveMode::NonRecursive) {
                Ok(()) => Shaders { dir, _watcher: Some(w), changes: Some(rx), embedded_only: false },
                Err(e) => {
                    eprintln!("warning: shader hot reload disabled: {e}");
                    Shaders { dir, _watcher: None, changes: None, embedded_only: false }
                }
            },
            _ => Shaders { dir, _watcher: None, changes: None, embedded_only: false },
        }
    }

    /// Shaders that only use the copies baked into the executable (no disk,
    /// no watching). Used as the fallback when a file on disk is broken.
    pub fn embedded_only() -> Shaders {
        Shaders { dir: PathBuf::new(), _watcher: None, changes: None, embedded_only: true }
    }

    pub fn load(&self, name: &str) -> String {
        if self.embedded_only {
            return embedded(name).to_string();
        }
        // fluid.wgsl is the second half of the particle shader (one module,
        // so the flow and the particles share their structs and bindings).
        let read = |file: &str| std::fs::read_to_string(self.dir.join(file));
        let text = if name == "particles.wgsl" {
            read(name).and_then(|a| Ok(format!("{a}\n{}", read("fluid.wgsl")?)))
        } else {
            read(name)
        };
        text.unwrap_or_else(|_| embedded(name).to_string())
    }

    /// True if any shader file changed since the last call.
    pub fn changed(&self) -> bool {
        let Some(rx) = &self.changes else { return false };
        // Editors often write a file in several steps; drain them all.
        let mut any = false;
        while rx.try_recv().is_ok() {
            any = true;
        }
        any
    }
}

impl Default for Shaders {
    fn default() -> Self {
        Self::new()
    }
}

fn embedded(name: &str) -> &'static str {
    match name {
        "particles.wgsl" => concat!(include_str!("../shaders/particles.wgsl"), "\n", include_str!("../shaders/fluid.wgsl")),
        "bloom.wgsl" => include_str!("../shaders/bloom.wgsl"),
        "tonemap.wgsl" => include_str!("../shaders/tonemap.wgsl"),
        "lattice.wgsl" => include_str!("../shaders/lattice.wgsl"),
        "bodies.wgsl" => include_str!("../shaders/bodies.wgsl"),
        "haze.wgsl" => include_str!("../shaders/haze.wgsl"),
        "fractal.wgsl" => include_str!("../shaders/fractal.wgsl"),
        _ => "",
    }
}

/// Run `build` inside a wgpu "error scope", so a broken shader becomes an
/// `Err` we can print instead of wgpu's default (a panic).
pub fn checked<T>(device: &wgpu::Device, build: impl FnOnce() -> T) -> Result<T, String> {
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let value = build();
    match pollster::block_on(scope.pop()) {
        None => Ok(value),
        Some(err) => Err(err.to_string()),
    }
}

/// Build a pipeline at startup. If the shader on disk is broken (a bad
/// edit left behind), warn and use the copy baked into the executable, so
/// the engine still starts. If that copy is broken too, the build itself
/// is wrong, and there is nothing sensible to do but stop.
pub fn build_at_startup<T>(file: &str, shaders: &Shaders, build: impl Fn(&Shaders) -> Result<T, String>) -> T {
    match build(shaders) {
        Ok(value) => value,
        Err(e) => {
            eprintln!("warning: shaders/{file} on disk is broken, using the built-in copy instead:\n{e}");
            build(&Shaders::embedded_only())
                .unwrap_or_else(|e| panic!("the built-in copy of {file} is broken (a bug in this build): {e}"))
        }
    }
}

/// What the Rust side binds at one `@group(g) @binding(b)` slot.
pub struct ExpectedBinding {
    pub group: u32,
    pub binding: u32,
    /// Bytes of the Rust struct (for a storage array: of one element).
    pub size: u64,
    /// Rust type name, for error messages.
    pub name: &'static str,
    /// Byte offset of each field in the Rust struct, by WGSL member name.
    /// Sizes alone miss two same-size fields swapped; offsets catch that.
    /// Empty = only the size is checked.
    pub fields: Vec<(&'static str, usize)>,
}

/// Parse a WGSL source on the CPU and check that every resource it declares
/// is one the engine provides, with the same byte size as the Rust struct.
/// Hot reload calls this before touching the GPU, so an edited shader that
/// disagrees with the Rust side is rejected (old pipeline kept) instead of
/// crashing the engine.
pub fn check_bindings(file: &str, source: &str, expected: &[ExpectedBinding]) -> Result<(), String> {
    use wgpu::naga;
    let module = naga::front::wgsl::parse_str(source).map_err(|e| format!("{file}: {}", e.emit_to_string(source)))?;
    // The layouter works out sizes and alignments the way the GPU sees them.
    let mut layouter = naga::proc::Layouter::default();
    layouter.update(module.to_ctx()).map_err(|e| format!("{file}: {e}"))?;
    for (_, var) in module.global_variables.iter() {
        let Some(slot) = &var.binding else { continue };
        let var_name = var.name.as_deref().unwrap_or("?");
        let Some(want) = expected.iter().find(|e| e.group == slot.group && e.binding == slot.binding) else {
            return Err(format!(
                "{file}: `{var_name}` uses @group({}) @binding({}), which the engine does not provide",
                slot.group, slot.binding
            ));
        };
        // A runtime-sized array (`array<Particle>`) is compared per element.
        let size = match module.types[var.ty].inner {
            // Textures and samplers have no byte size to compare.
            naga::TypeInner::Image { .. } | naga::TypeInner::Sampler { .. } => continue,
            naga::TypeInner::Array { size: naga::ArraySize::Dynamic, stride, .. } => stride as u64,
            _ => layouter[var.ty].size as u64,
        };
        if size != want.size {
            return Err(format!(
                "{file}: `{var_name}` (@binding({})) is {size} bytes in WGSL but the Rust `{}` is {} bytes; keeping the old shader",
                slot.binding, want.name, want.size
            ));
        }
        // Same size is not enough: each field must also sit at the same place.
        let wgsl = struct_offsets(&module, var.ty);
        for (field, rust_offset) in &want.fields {
            match wgsl.iter().find(|(n, _)| n == field) {
                Some((_, wgsl_offset)) if wgsl_offset == rust_offset => {}
                Some((_, wgsl_offset)) => {
                    return Err(format!(
                        "{file}: field `{}.{field}` is at byte {wgsl_offset} in WGSL but at byte {rust_offset} in Rust; keeping the old shader",
                        want.name
                    ));
                }
                None => return Err(format!("{file}: struct `{}` has no field `{field}`; keeping the old shader", want.name)),
            }
        }
    }
    Ok(())
}

/// Member offsets of the struct behind a binding (for an array: of its
/// element). Not a struct (a texture, a plain number) = no members.
pub(crate) fn struct_offsets(module: &wgpu::naga::Module, ty: wgpu::naga::Handle<wgpu::naga::Type>) -> Vec<(String, usize)> {
    use wgpu::naga::TypeInner;
    let ty = match module.types[ty].inner {
        TypeInner::Array { base, .. } => base,
        _ => ty,
    };
    match &module.types[ty].inner {
        TypeInner::Struct { members, .. } => {
            members.iter().map(|m| (m.name.clone().unwrap_or_default(), m.offset as usize)).collect()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use wgpu::naga;

    /// Parse and validate every embedded shader on the CPU (no GPU needed),
    /// so a WGSL typo fails `cargo test` instead of the running engine.
    #[test]
    fn embedded_shaders_validate() {
        for name in ["particles.wgsl", "bloom.wgsl", "tonemap.wgsl", "lattice.wgsl", "bodies.wgsl", "haze.wgsl", "fractal.wgsl"] {
            let module = naga::front::wgsl::parse_str(super::embedded(name))
                .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(super::embedded(name))));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
                .validate(&module)
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }

    /// `SimParams` / `Params` and the particle struct must match between
    /// Rust and WGSL, byte for byte.
    #[test]
    fn sim_params_size_matches_wgsl() {
        let module = naga::front::wgsl::parse_str(super::embedded("particles.wgsl")).unwrap();
        let mut layouter = naga::proc::Layouter::default();
        layouter.update(module.to_ctx()).unwrap();
        let size_of = |name: &str| {
            let (handle, _) = module.types.iter().find(|(_, t)| t.name.as_deref() == Some(name)).unwrap();
            layouter[handle].size as usize
        };
        assert_eq!(size_of("Params"), std::mem::size_of::<crate::scene::SimParams>());
        assert_eq!(size_of("Particle"), crate::particles::PARTICLE_SIZE as usize);
        assert_eq!(size_of("View"), std::mem::size_of::<crate::camera::ViewUniform>());
        assert_eq!(size_of("Emitter"), std::mem::size_of::<crate::scene::GpuEmitter>());
        assert_eq!(size_of("Sink"), std::mem::size_of::<crate::scene::GpuSink>());
        assert_eq!(size_of("Vortex"), std::mem::size_of::<crate::scene::GpuVortex>());
    }

    /// Member offsets of a WGSL struct, by name.
    fn wgsl_offsets(file: &str, name: &str) -> Vec<(String, usize)> {
        let module = naga::front::wgsl::parse_str(super::embedded(file)).unwrap();
        let (ty, _) = module.types.iter().find(|(_, t)| t.name.as_deref() == Some(name)).unwrap();
        super::struct_offsets(&module, ty)
    }

    /// Not just the size: every field must sit at the same byte offset in
    /// Rust and WGSL, or values silently land in the wrong place.
    #[test]
    fn uniform_offsets_match_wgsl() {
        use crate::post::TonemapParams as T;
        use crate::scene::GpuEmitter as E;
        use std::mem::offset_of;
        let params = crate::particles::sim_params_fields();
        let emitter = [
            ("pos", offset_of!(E, pos)),
            ("dir", offset_of!(E, dir)),
            ("speed_life", offset_of!(E, speed_life)),
            ("color", offset_of!(E, color)),
            ("burst", offset_of!(E, burst)),
        ];
        use crate::lattice::{LatticeParams as L, LatticeSink as LS};
        let lattice = crate::lattice::lattice_params_fields();
        let lattice_sink = [("pos_strength", offset_of!(LS, pos_strength)), ("radius", offset_of!(LS, radius))];
        use crate::bodies::{BodyParams as BP, GpuBody as GB};
        let body_params = crate::bodies::body_params_fields();
        let body = [
            ("pos_size", offset_of!(GB, pos_size)),
            ("color_fill", offset_of!(GB, color_fill)),
            ("shape", offset_of!(GB, shape)),
            ("morph", offset_of!(GB, morph)),
        ];
        let tonemap = crate::post::tonemap_fields();
        let haze = crate::haze::haze_params_fields();
        let fractal = crate::fractal::fractal_params_fields();
        for (file, name, rust) in [
            ("particles.wgsl", "Params", &params[..]),
            ("particles.wgsl", "Emitter", &emitter[..]),
            ("tonemap.wgsl", "TonemapParams", &tonemap[..]),
            ("lattice.wgsl", "LatticeParams", &lattice[..]),
            ("lattice.wgsl", "LatticeSink", &lattice_sink[..]),
            ("bodies.wgsl", "BodyParams", &body_params[..]),
            ("bodies.wgsl", "Body", &body[..]),
            ("haze.wgsl", "HazeParams", &haze[..]),
            ("fractal.wgsl", "FractalParams", &fractal[..]),
        ] {
            let wgsl = wgsl_offsets(file, name);
            for (field, offset) in rust {
                let found = wgsl.iter().find(|(n, _)| n == field).unwrap_or_else(|| panic!("{name}.{field} missing"));
                assert_eq!(found.1, *offset, "{name}.{field}");
            }
        }
        let size_of = |file: &str, name: &str| {
            let module = naga::front::wgsl::parse_str(super::embedded(file)).unwrap();
            let mut layouter = naga::proc::Layouter::default();
            layouter.update(module.to_ctx()).unwrap();
            let (handle, _) = module.types.iter().find(|(_, t)| t.name.as_deref() == Some(name)).unwrap();
            layouter[handle].size as usize
        };
        assert_eq!(size_of("tonemap.wgsl", "TonemapParams"), std::mem::size_of::<T>());
        assert_eq!(size_of("lattice.wgsl", "LatticeParams"), std::mem::size_of::<L>());
        assert_eq!(size_of("lattice.wgsl", "LatticeSink"), std::mem::size_of::<LS>());
        assert_eq!(size_of("lattice.wgsl", "View"), std::mem::size_of::<crate::camera::ViewUniform>());
        assert_eq!(size_of("bodies.wgsl", "BodyParams"), std::mem::size_of::<BP>());
        assert_eq!(size_of("bodies.wgsl", "Body"), std::mem::size_of::<GB>());
        assert_eq!(size_of("haze.wgsl", "HazeParams"), std::mem::size_of::<crate::haze::HazeParams>());
        assert_eq!(size_of("fractal.wgsl", "FractalParams"), std::mem::size_of::<crate::fractal::FractalParams>());
        assert_eq!(size_of("bodies.wgsl", "View"), std::mem::size_of::<crate::camera::ViewUniform>());
    }

    #[test]
    fn post_shaders_pass_binding_check() {
        super::check_bindings("bloom.wgsl", super::embedded("bloom.wgsl"), &crate::post::bloom_bindings()).unwrap();
        super::check_bindings("tonemap.wgsl", super::embedded("tonemap.wgsl"), &crate::post::tonemap_bindings()).unwrap();
        // A tonemap uniform that grew without the Rust side is refused.
        let grown = super::embedded("tonemap.wgsl").replace("    _pad: f32,", "    _pad: f32,\n    extra: vec4f,");
        assert!(super::check_bindings("tonemap.wgsl", &grown, &crate::post::tonemap_bindings()).is_err());
    }

    #[test]
    fn lattice_shader_passes_binding_check() {
        let source = super::embedded("lattice.wgsl");
        super::check_bindings("lattice.wgsl", source, &crate::lattice::expected_bindings()).unwrap();
        // A lattice uniform that grew without the Rust side is refused.
        let grown = source.replace("    sink_count: u32,", "    sink_count: u32,\n    extra: vec4f,");
        let err = super::check_bindings("lattice.wgsl", &grown, &crate::lattice::expected_bindings()).unwrap_err();
        assert!(err.contains("LatticeParams"), "{err}");
    }

    #[test]
    fn body_shader_passes_binding_check() {
        let source = super::embedded("bodies.wgsl");
        super::check_bindings("bodies.wgsl", source, &crate::bodies::expected_bindings()).unwrap();
        // A body uniform that grew without the Rust side is refused.
        let grown = source.replace("    _pad1: u32,", "    _pad1: u32,\n    extra: vec4f,");
        let err = super::check_bindings("bodies.wgsl", &grown, &crate::bodies::expected_bindings()).unwrap_err();
        assert!(err.contains("BodyParams"), "{err}");
    }

    #[test]
    fn embedded_particle_shader_passes_binding_check() {
        let source = super::embedded("particles.wgsl");
        super::check_bindings("particles.wgsl", source, &crate::particles::expected_bindings()).unwrap();
    }

    /// The hot-reload crash we saw: a shader whose uniform struct grew
    /// without the Rust side. Must be an `Err`, not a panic.
    #[test]
    fn mismatched_shader_is_rejected() {
        let source = super::embedded("particles.wgsl").replace("    streak: f32,", "    streak: f32,\n    extra: vec4f,");
        let err = super::check_bindings("particles.wgsl", &source, &crate::particles::expected_bindings()).unwrap_err();
        assert!(err.contains("SimParams"), "{err}");

        let source = super::embedded("particles.wgsl").replace("@binding(3)", "@binding(7)");
        assert!(super::check_bindings("particles.wgsl", &source, &crate::particles::expected_bindings()).is_err());

        // The counters array (spawn budget + sink mass) must match too.
        let source = super::embedded("particles.wgsl").replace("array<atomic<i32>, MAX_EMITTERS + MAX_SINKS>", "array<atomic<i32>, MAX_EMITTERS>");
        let err = super::check_bindings("particles.wgsl", &source, &crate::particles::expected_bindings()).unwrap_err();
        assert!(err.contains("SpawnBudget"), "{err}");

        let broken = "fn oops( {";
        assert!(super::check_bindings("particles.wgsl", broken, &[]).is_err());
    }

    /// The value of `const NAME: type = value;` in a shader's text.
    fn wgsl_const(source: &str, name: &str) -> String {
        let line = source
            .lines()
            .find(|l| l.starts_with(&format!("const {name}:")))
            .unwrap_or_else(|| panic!("no `const {name}` in the shader"));
        let value = line.split('=').nth(1).unwrap().trim().trim_end_matches(';');
        value.trim_end_matches('u').to_string()
    }

    /// The slot counts and weight scale written in particles.wgsl must be
    /// the same numbers as the Rust constants.
    #[test]
    fn particle_shader_constants_match_rust() {
        let source = super::embedded("particles.wgsl");
        assert_eq!(wgsl_const(source, "MAX_EMITTERS"), crate::scene::MAX_EMITTERS.to_string());
        assert_eq!(wgsl_const(source, "MAX_SINKS"), crate::scene::MAX_SINKS.to_string());
        assert_eq!(wgsl_const(source, "MAX_VORTICES"), crate::scene::MAX_VORTICES.to_string());
        let steps: f32 = wgsl_const(source, "WEIGHT_STEPS").parse().unwrap();
        assert_eq!(steps, crate::particles::WEIGHT_STEPS);
    }

    /// Two same-size fields swapped: the size check passes, the offset
    /// check must not.
    #[test]
    fn swapped_fields_are_rejected() {
        let source = super::embedded("particles.wgsl");
        let i = source.find("    point_size: f32,").expect("point_size field");
        let j = source.find("    streak: f32,").expect("streak field");
        assert!(i < j);
        let swapped = source
            .replace("    point_size: f32,", "    TMP_A")
            .replace("    streak: f32,", "    point_size: f32,")
            .replace("    TMP_A", "    streak: f32,");
        let err = super::check_bindings("particles.wgsl", &swapped, &crate::particles::expected_bindings()).unwrap_err();
        assert!(err.contains("SimParams.point_size") || err.contains("SimParams.streak"), "{err}");
        assert!(err.contains("in WGSL") && err.contains("in Rust"), "{err}");
    }

    /// A broken file on disk falls back to the built-in copy at startup.
    #[test]
    fn startup_falls_back_to_embedded() {
        let disk = super::Shaders::new();
        let calls = std::cell::Cell::new(0);
        let value = super::build_at_startup("particles.wgsl", &disk, |s| {
            calls.set(calls.get() + 1);
            if s.embedded_only { Ok(s.load("particles.wgsl")) } else { Err("pretend the disk copy is bad".to_string()) }
        });
        assert_eq!(calls.get(), 2);
        assert_eq!(value, super::embedded("particles.wgsl"));
    }
}
