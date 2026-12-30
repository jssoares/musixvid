//! `SceneRuntime`: owns a validated scene plus all per-binding state, and turns
//! each `FrameContext` into a `SceneState`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use glam::{Quat, Vec3};

use super::error::SceneErrors;
use super::eval::{Ctx, Inst, eval};
use super::feed::FeedState;
use super::focus::{Focus, follow_zoom, smooth_k};
use super::grid::Grid;
use super::edit::fit_state;
use super::model::*;
use super::moves::{MovesNow, MovesState, turn_offset};
use super::spawn::{Grow, SpawnerRun, Swallowed, instance_key};
use super::state::*;
use crate::terrain::Land;
use super::validate::{EntityRef, Names, Plan, validate};
use super::wells::{self, Well};
use crate::analysis::Analysis;
use crate::frame::FrameContext;
use crate::bodies::MAX_BODIES;
use crate::scene::{MAX_EMITTERS, MAX_SINKS, MAX_VORTICES, hsv_to_rgb};

#[derive(Clone)]
pub struct SceneRuntime {
    scene: Scene,
    /// Names the scene was validated against (kept to re-check live edits).
    names: Names,
    plan: Plan,
    grid: Grid,
    /// Entity positions this frame, by id. Kept between frames so the id
    /// Strings are only allocated once (cleared when the scene changes).
    positions: HashMap<String, Vec3>,
    /// Bumped on every scene swap; lets the overlay skip re-copying an
    /// unchanged scene each frame. Taken from one counter shared by every
    /// runtime (see `next_generation`), so a freshly loaded scene never
    /// reuses a number an older runtime already handed out.
    generation: u64,
    /// Scene signal values from this frame.
    signal_values: HashMap<String, f32>,
    /// Latest MIDI note number per voice (`pitch` and `note` read it).
    notes: HashMap<String, f32>,
    /// Was each sink's `release.when` on last frame (for edge detection)?
    release_was_on: Vec<bool>,
    /// Every voice's events as (time, strength), for spawners.
    voice_events: HashMap<String, Vec<(f64, f32)>>,
    /// Track length (seconds), for beat/bar spawners without a beat grid.
    duration: f64,
    /// A cheap copy of the bundle (its data is shared), to precompute
    /// `accumulate` values when the scene is loaded or edited.
    analysis: Analysis,
    /// One running state per `scene.spawners` entry.
    spawn_runs: Vec<SpawnerRun>,
    /// Spawned things dropped last frame because a GPU list was full.
    last_dropped: usize,
    /// Where the action was last frame (`focus.*` sources lag one frame).
    focus: Focus,
    /// `camera.follow`'s smoothed (target, zoom); None until the first frame.
    follow_state: Option<(Vec3, f32)>,
    /// `camera.moves`' smoothers and its last change.
    moves_state: MovesState,
    /// `lattice.feed`: the patches of finer grid around fed wells.
    feed_state: FeedState,
    /// `container.drift`: (time of the last frame, turns drifted so far).
    haze_phase: (f64, f32),
    /// Normalised mass (held particles / absorb_scale) per sink key (see
    /// `SinkState::key`), as last read back from the GPU.
    masses: HashMap<String, f32>,
    /// The lattice's scroll so far (lines, 0..1) and the beat position it
    /// was last advanced at.
    scroll: ([f32; 2], Option<f64>),
    /// The same scroll unwrapped, in scene units (x, y): how far the land
    /// (`lattice.terrain`) has glided past. None until the first frame.
    travel: Option<[f64; 2]>,
    /// Drift offset of each authored sink from wells pulling on each other
    /// (spawned wells keep theirs in their `Instance`).
    well_drift: Vec<Vec3>,
    /// Playhead last frame, to reset `well_drift` on a backwards seek
    /// (spawners replay from the start then, so everything starts fresh).
    wells_t: f64,
}

/// A new, never-used generation number. One counter for the whole program:
/// if each runtime started at 0, a scene reloaded from disk could get the
/// same number as the old one and the cards would keep showing old values.
fn next_generation() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

impl SceneRuntime {
    /// Validate `scene` against the analysis bundle and get ready to evaluate.
    pub fn new(scene: Scene, analysis: &Analysis) -> Result<SceneRuntime, SceneErrors> {
        Self::with_names(scene, analysis, &Names::from_manifest(&analysis.manifest))
    }

    /// Like `new`, but validating against `names` (e.g. the manifest plus extras).
    pub fn with_names(scene: Scene, analysis: &Analysis, names: &Names) -> Result<SceneRuntime, SceneErrors> {
        let plan = validate(&scene, names)?;
        let voice_events = analysis
            .events
            .iter()
            .map(|(v, evs)| (v.clone(), evs.iter().map(|e| (e.time_s, e.strength)).collect()))
            .collect();
        let mut rt = SceneRuntime {
            release_was_on: vec![false; scene.sinks.len()],
            scene,
            names: names.clone(),
            plan,
            grid: Grid::from_manifest(&analysis.manifest),
            positions: HashMap::new(),
            generation: next_generation(),
            signal_values: HashMap::new(),
            notes: HashMap::new(),
            voice_events,
            duration: analysis.duration_s(),
            analysis: analysis.clone(),
            spawn_runs: Vec::new(),
            last_dropped: 0,
            focus: Focus::default(),
            follow_state: None,
            moves_state: MovesState::default(),
            feed_state: FeedState::default(),
            haze_phase: (0.0, 0.0),
            masses: HashMap::new(),
            scroll: ([0.0; 2], None),
            travel: None,
            well_drift: Vec::new(),
            wells_t: f64::NEG_INFINITY,
        };
        rt.spawn_runs = rt.build_spawn_runs();
        rt.fill_step_times();
        rt.fill_accumulators();
        // MUSIXVID_LOG_BIRTHS=1: print when each spawner will spawn (for tuning;
        // after the accumulators, which white holes' `drain` needs).
        if std::env::var_os("MUSIXVID_LOG_BIRTHS").is_some() {
            for (sp, run) in rt.scene.spawners.iter().zip(&rt.spawn_runs) {
                let at: Vec<String> = run.spawn_times(sp, &rt.grid).iter().map(|t| format!("{t:.1}")).collect();
                eprintln!("births {}: {}", sp.id, at.join(" "));
            }
        }
        Ok(rt)
    }

    /// Fresh spawner states for the current scene (they replay from the
    /// start on the next frame, so nothing visible is lost).
    fn build_spawn_runs(&self) -> Vec<SpawnerRun> {
        let g = &self.grid;
        let ones = |times: Vec<f64>| times.into_iter().map(|t| (t, 1.0)).collect();
        self.scene
            .spawners
            .iter()
            .map(|sp| {
                let triggers = match &sp.on {
                    SpawnOn::Voice(v) => self.voice_events.get(v).cloned().unwrap_or_default(),
                    SpawnOn::Beat => ones(g.beat_times(false, self.duration)),
                    SpawnOn::Bar => ones(g.beat_times(true, self.duration)),
                    SpawnOn::Section => ones(g.section_starts()),
                    SpawnOn::Signal(name) => signal_triggers(&self.analysis, name, sp.threshold, self.duration),
                };
                SpawnerRun::new(sp, triggers)
            })
            .collect()
    }

    /// Give every `steps` value the sorted times of its qualifying events
    /// (done once per scene load/edit, so evaluating is a binary search).
    fn fill_step_times(&mut self) {
        let (g, dur, events) = (&self.grid, self.duration, &self.voice_events);
        super::edit::for_each_value(&mut self.scene, &mut |_, v| {
            if let Source::Steps(st) = &mut v.source {
                st.times = step_times(g, dur, events, &st.on, st.threshold);
            }
        });
    }

    /// Work out the running total of every `accumulate` value over the whole
    /// song (after `fill_step_times`, so `steps` inside it work). Skipped
    /// for those whose input hasn't changed since, so live edits stay cheap.
    fn fill_accumulators(&mut self) {
        let (analysis, grid, dur) = (&self.analysis, &self.grid, self.duration);
        super::edit::for_each_value(&mut self.scene, &mut |_, v| {
            if let Source::Accumulate(a) = &mut v.source {
                let key = (a.input.clone(), a.decay);
                if a.built_from.as_ref() != Some(&key) {
                    a.table = accumulate_table(&key.0, a.decay, analysis, grid, dur);
                    a.built_from = Some(key);
                }
            }
        });
    }

    /// How many spawned things were dropped last frame because the GPU
    /// lists (8 sinks, 32 emitters, 8 vortices, 48 bodies) were full.
    /// Hand over the weight each sink swallowed (by `SinkState::key`)
    /// since the last readback (`lattice.feed.give_back`).
    pub fn add_sink_eaten(&mut self, eaten: &HashMap<String, f32>) {
        self.feed_state.eat(eaten);
    }

    /// Hand over the total particle weight each sink holds (by
    /// `SinkState::key`), read back from the GPU a frame or two late.
    pub fn set_sink_weights(&mut self, weights: &HashMap<String, f32>) {
        let scale = self.scene.absorb_scale;
        self.masses = weights.iter().map(|(k, &w)| (k.clone(), w / scale)).collect();
    }

    pub fn dropped(&self) -> usize {
        self.last_dropped
    }

    /// For the timeline: (spawner id, kind, event times) of the spawners that
    /// make drive releases (kind `MARK_DRIVE`), wells (`MARK_WELL`) or white
    /// holes (`MARK_WHITE`: spawners with a `store`).
    pub fn spawn_marks(&self) -> Vec<(String, u8, Vec<f64>)> {
        self.scene
            .spawners
            .iter()
            .zip(&self.spawn_runs)
            .filter_map(|(sp, run)| {
                use crate::timeline::{MARK_DRIVE, MARK_WELL, MARK_WHITE};
                let kind = if sp.formation.is_some() {
                    MARK_DRIVE
                } else if matches!(sp.template, super::model::Template::Sink(_)) {
                    MARK_WELL
                } else if sp.store > 0.0 {
                    MARK_WHITE
                } else {
                    return None;
                };
                Some((sp.id.clone(), kind, run.spawn_times(sp, &self.grid)))
            })
            .collect()
    }

    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    /// The signal and voice names this scene may use.
    /// Copy the running scene's live readouts (`Value::last`) into `into`,
    /// an unchanged copy of it, so the inspector's numbers stay live without
    /// cloning the whole scene every frame.
    pub fn copy_live_values(&mut self, into: &mut Scene) {
        let mut lasts = Vec::new();
        super::edit::for_each_value(&mut self.scene, &mut |_, v| lasts.push(v.last));
        let mut it = lasts.into_iter();
        super::edit::for_each_value(into, &mut |_, v| {
            if let Some(x) = it.next() {
                v.last = x;
            }
        });
    }

    /// Changes on every scene swap or new runtime (see `replace_scene`).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn names(&self) -> &Names {
        &self.names
    }

    /// Change the scene in place (live editing). `f` edits a copy; the copy
    /// is validated and only swapped in if it is fine, so a bad edit (e.g. an
    /// unknown signal) is rejected and the running scene is untouched.
    /// Operator state (smoothers, envelopes) travels with each `Value`, so
    /// it survives the edit; particles live on the GPU and are not touched.
    pub fn edit(&mut self, f: impl FnOnce(&mut Scene)) -> Result<(), SceneErrors> {
        let mut scene = self.scene.clone();
        f(&mut scene);
        self.replace_scene(scene)
    }

    /// Swap in an edited copy of the scene (see `edit`).
    pub fn replace_scene(&mut self, mut scene: Scene) -> Result<(), SceneErrors> {
        fit_state(&mut scene);
        let plan = validate(&scene, &self.names)?;
        // Keep release edge memory per sink (entities are not added/removed
        // by the inspector, but stay safe if the count changes).
        self.release_was_on.resize(scene.sinks.len(), false);
        self.well_drift.resize(scene.sinks.len(), Vec3::ZERO);
        // Keep each spawner's running state by its id, to hand over below.
        let old_ids = self.scene.spawners.iter().map(|sp| sp.id.clone());
        let mut old_runs: HashMap<String, SpawnerRun> = old_ids.zip(std::mem::take(&mut self.spawn_runs)).collect();
        self.scene = scene;
        self.plan = plan;
        self.positions.clear();
        self.generation = next_generation();
        self.spawn_runs = self.build_spawn_runs();
        // Spawners whose triggers didn't change carry on where they were
        // (so a slider move doesn't bring back swallowed holes or undo
        // drift); the others replay from their triggers.
        for (sp, run) in self.scene.spawners.iter().zip(self.spawn_runs.iter_mut()) {
            if let Some(old) = old_runs.remove(&sp.id) {
                run.carry_from(old);
            }
        }
        self.fill_step_times();
        self.fill_accumulators();
        Ok(())
    }

    /// A scene signal or built-in source (`moves.lane`...) as of the last frame.
    pub fn signal(&self, name: &str) -> Option<f32> {
        self.signal_values.get(name).copied()
    }

    /// Evaluate every binding for this frame. `aspect` is output width / height.
    pub fn evaluate(&mut self, frame: &FrameContext, aspect: f32) -> SceneState {
        let SceneRuntime {
            scene, plan, grid, positions, signal_values, notes, release_was_on, spawn_runs, last_dropped, focus, follow_state, moves_state, feed_state, haze_phase, masses, scroll, travel, voice_events, well_drift, wells_t, ..
        } = self;
        let masses = &*masses;
        // Authored wells start from their own place again after a backwards
        // seek, like spawned ones do (so a replay looks the same).
        well_drift.resize(scene.sinks.len(), Vec3::ZERO);
        if frame.t < *wells_t {
            well_drift.fill(Vec3::ZERO);
        }
        *wells_t = frame.t;

        // Last frame's focus, readable as `focus.x` etc. by any value below.
        for (name, x) in focus.signals() {
            signal_values.insert(name.to_string(), x);
        }

        // `camera.moves` first, so `moves.lane` / `moves.side` are this frame's.
        let moves = match &scene.camera.moves {
            Some(m) => moves_state.step(m, frame, grid, voice_events),
            None => MovesNow::default(),
        };
        signal_values.insert("moves.lane".into(), moves.lane());
        signal_values.insert("moves.side".into(), moves.side());

        // Notes hold between events, so remember the latest per voice.
        for e in &frame.events {
            if let Some(hz) = e.pitch_hz.filter(|hz| *hz > 0.0) {
                notes.insert(e.voice.clone(), super::eval::hz_to_note(hz as f32));
            }
        }
        let notes = &*notes;

        // Scene signals, dependencies first; each sees the ones before it.
        for &i in &plan.signal_order {
            let cx = Ctx { frame, grid, scene_signals: signal_values, notes, velocity: 0.0, aspect, inst: None, masses, land: None };
            let (name, value) = &mut scene.signals[i];
            let x = eval(value, &cx);
            signal_values.insert(name.clone(), x);
        }
        let cx = Ctx { frame, grid, scene_signals: signal_values, notes, velocity: 0.0, aspect, inst: None, masses, land: None };

        // The grid's scroll and the land, before anything is placed (so
        // `valley:` / `ground:` positions and the camera can use the land).
        // Beats since last frame drive the lattice scroll. Clamped, so a
        // seek doesn't make the grid jump many lines (it wraps anyway).
        let beat_now = grid.beat_pos(frame.t);
        let beats = scroll.1.map_or(0.0, |was| (beat_now - was).clamp(-1.0, 1.0)) as f32;
        let beats_unclamped = scroll.1.map(|was| beat_now - was);
        scroll.1 = Some(beat_now);
        let mut spacing = 0.0;
        let mut lattice_pos = Vec3::ZERO;
        let mut land = None;
        if let Some(l) = scene.lattice.as_mut() {
            spacing = eval(&mut l.spacing, &cx);
            lattice_pos = vec3(&mut l.pos, &cx);
            let rates = [eval(&mut l.scroll[0], &cx), eval(&mut l.scroll[1], &cx)];
            for (axis, phase) in scroll.0.iter_mut().enumerate() {
                *phase = scroll_step(*phase, rates[axis], beats);
            }
            *travel = Some(travel_step(*travel, rates, spacing, beat_now, beats_unclamped));
            if let Some(t) = &mut l.terrain {
                let offset = travel.unwrap_or_default();
                land = Some(Land {
                    terrain: crate::terrain::Terrain {
                        height: eval(&mut t.height, &cx).max(0.0),
                        roughness: eval(&mut t.roughness, &cx).max(0.0),
                        valley_width: eval(&mut t.valley_width, &cx).max(0.0),
                        wind: eval(&mut t.wind, &cx),
                        bend_every: eval(&mut t.bend_every, &cx),
                        seed: eval(&mut t.seed, &cx),
                    },
                    offset: [offset[0] as f32, offset[1] as f32],
                    base_z: lattice_pos.z,
                });
            }
        }
        let cx = Ctx { land: land.as_ref(), ..cx };

        // Entity positions, `around` targets first.
        for r in &plan.entity_order {
            let (id, pos) = match *r {
                EntityRef::Emitter(i) => {
                    let e = &mut scene.emitters[i];
                    (&e.id, &mut e.pos)
                }
                EntityRef::Sink(i) => {
                    let e = &mut scene.sinks[i];
                    (&e.id, &mut e.pos)
                }
                EntityRef::Vortex(i) => {
                    let e = &mut scene.vortices[i];
                    (&e.id, &mut e.pos)
                }
            };
            let mut p = position(pos, &cx, positions);
            if let EntityRef::Sink(i) = *r {
                p += well_drift[i]; // the pull from other wells, on top
            }
            match positions.get_mut(id.as_str()) {
                Some(slot) => *slot = p,
                None => _ = positions.insert(id.clone(), p),
            }
        }

        // Bodies: emitters', then sinks', then vortices' (drawn in that order).
        let mut bodies = Vec::new();
        for e in &mut scene.emitters {
            bodies.extend(e.body.as_mut().map(|b| body(b, positions[&e.id], &cx)));
        }
        // Which entity (and body) each real well came from, so the well
        // step below can write back. A fixed array: no allocation per frame.
        let mut links = [WellLink::default(); MAX_SINKS];
        for (i, s) in scene.sinks.iter_mut().enumerate() {
            let scx = sink_ctx(&cx, &s.id);
            if let Some(b) = s.body.as_mut() {
                if let Some(l) = links.get_mut(i) {
                    *l = WellLink { owner: WellOwner::Authored(i), body: Some(bodies.len()) };
                }
                bodies.push(body(b, positions[&s.id], &scx));
            } else if let Some(l) = links.get_mut(i) {
                *l = WellLink { owner: WellOwner::Authored(i), body: None };
            }
        }
        for v in &mut scene.vortices {
            bodies.extend(v.body.as_mut().map(|b| body(b, positions[&v.id], &cx)));
        }

        let mut emitters = Vec::new();
        let mut bursts = Vec::new();
        for (index, e) in scene.emitters.iter_mut().enumerate() {
            let pos = positions[&e.id];
            emitters.push(emitter_state(e, pos, index, &cx, positions, &mut bursts));
        }

        let mut sinks = Vec::new();
        let mut releases = Vec::new();
        for (index, s) in scene.sinks.iter_mut().enumerate() {
            if let Some(r) = &mut s.release {
                // Fire once when `when` goes from off (<= 0.5) to on.
                let on = eval(&mut r.when, &cx) > 0.5;
                let force = eval(&mut r.force, &cx);
                if on && !release_was_on[index] {
                    releases.push(ReleaseTrigger { sink: index, force });
                }
                release_was_on[index] = on;
            }
            let scx = sink_ctx(&cx, &s.id);
            let mut st = sink_state(s, positions[&s.id], &scx, s.id.clone());
            if let Some(b) = links.get(index).and_then(|l| l.body).map(|b| &bodies[b]) {
                st.rim = b.size;
                st.ball = if b.sphere { b.size } else { 0.0 };
            }
            sinks.push(st);
        }

        let mut vortices: Vec<VortexState> =
            scene.vortices.iter_mut().map(|v| vortex_state(v, positions[&v.id], &cx)).collect();

        // Spawned instances go after the fixed entities, within the GPU caps.
        let mut dropped = 0;
        let mut formations = Vec::new();
        // `min_gap`: where the live holes of every spawner with a gap are
        // now; a new one must keep its room from them (and from each other).
        let mut placed: Vec<Vec3> = Vec::new();
        if scene.spawners.iter().any(|sp| sp.min_gap > 0.0) {
            for (sp, run) in scene.spawners.iter().zip(spawn_runs.iter()) {
                if sp.min_gap <= 0.0 {
                    continue;
                }
                for inst in run.instances.iter().filter(|i| !i.merged) {
                    let icx = Ctx { inst: Some(run.inst_values(sp, grid, inst, frame.t)), ..cx };
                    if let Some(p) = probe_pos(&sp.template, &icx, positions) {
                        placed.push(p + inst.drift + run.roam(sp, inst, frame.t));
                    }
                }
            }
        }
        for (spi, (sp, run)) in scene.spawners.iter().zip(spawn_runs.iter_mut()).enumerate() {
            if sp.min_gap > 0.0 {
                let placed = &mut placed;
                run.advance_gated(sp, grid, frame.t, &mut |iv, roam| {
                    let icx = Ctx { inst: Some(*iv), ..cx };
                    let Some(p) = probe_pos(&sp.template, &icx, positions).map(|p| p + roam) else { return true };
                    if placed.iter().any(|q| q.distance(p) < sp.min_gap) {
                        return false;
                    }
                    placed.push(p);
                    true
                });
            } else {
                run.advance(sp, grid, frame.t);
            }
            for i in 0..run.instances.len() {
                if run.instances[i].merged {
                    continue; // swallowed by another well: ended early
                }
                // The mass belongs to the instance (its key), not to a GPU slot.
                let inst = &mut run.instances[i];
                let key = inst.key.get_or_insert_with(|| instance_key(&sp.id, inst.index)).as_str();
                let mass = masses.get(key).copied().unwrap_or(0.0);
                let mut iv = run.inst_values(sp, grid, &run.instances[i], frame.t);
                iv.mass = mass;
                let icx = Ctx { inst: Some(iv), ..cx };
                // `wander`: its own smooth path away from `pos` (zero if off).
                let roam = run.roam(sp, &run.instances[i], frame.t);
                let dying = super::spawn::dying(sp, grid, &run.instances[i], frame.t);
                // Borrow the two fields separately so both can be used below.
                let inst = &mut run.instances[i];
                let inst_key = &inst.key;
                let drift = inst.drift + roam;
                // `formation:` figures are thrown once, on the first frame (a
                // replay that lands mid-life doesn't throw a late one).
                let first = inst.entity.is_none() && frame.t - inst.spawn_t < 0.25;
                let entity = inst.entity.get_or_insert_with(|| sp.template.clone());
                let mut well = None;
                // Each arm: skip (and count) if that list is full, else evaluate.
                let (pos, b) = match entity {
                    Template::Sink(s) if sinks.len() < MAX_SINKS => {
                        let pos = position(&mut s.pos, &icx, positions) + drift;
                        let key = inst_key.clone().unwrap_or_default();
                        well = Some(sinks.len());
                        links[sinks.len()] = WellLink { owner: WellOwner::Spawned(spi, i), body: None };
                        let mut st = sink_state(s, pos, &icx, key);
                        // `fade_out`: past its life, a black hole dies away
                        // (shrinks with a ringdown) instead of vanishing.
                        if let Some(tau) = dying {
                            let (k, kr) = super::spawn::death_shape(sp, tau, st.strength);
                            st.strength *= k;
                            st.radius *= kr;
                            st.fade = (1.0 - tau * tau * (3.0 - 2.0 * tau)).max(0.0);
                        }
                        // `swallow`: a survivor grows by what it swallowed
                        // (and rings); a swallowed hole shrinks to nothing
                        // as it is drawn in (`step_wells` moves it).
                        if sp.swallow > 0.0 {
                            if !inst.grows.is_empty() {
                                let (ds, dr, w) = super::spawn::growth(sp, &inst.grows, frame.t);
                                st.strength = (st.strength + ds) * (1.0 + 0.6 * w);
                                st.radius = (st.radius + dr) * (1.0 + 0.25 * w);
                            }
                            if let Some(sw) = &inst.swallowed {
                                let e = super::spawn::swallow_ease(sp, sw.t0, frame.t);
                                st.strength *= 1.0 - e;
                                st.radius *= 1.0 - 0.7 * e;
                                st.fade = st.fade.min(1.0 - e);
                            }
                        }
                        sinks.push(st);
                        (pos, &mut s.body)
                    }
                    Template::Emitter(e) if emitters.len() < MAX_EMITTERS => {
                        let pos = position(&mut e.pos, &icx, positions) + roam;
                        let index = emitters.len();
                        emitters.push(emitter_state(e, pos, index, &icx, positions, &mut bursts));
                        if first && let (Some(f), Some(es), Some(iv)) = (&sp.formation, emitters.last(), icx.inst) {
                            formations.push(formation_burst(f, es, &iv, grid, frame.t));
                        }
                        (pos, &mut e.body)
                    }
                    Template::Vortex(v) if vortices.len() < MAX_VORTICES => {
                        let pos = position(&mut v.pos, &icx, positions) + roam;
                        vortices.push(vortex_state(v, pos, &icx));
                        (pos, &mut v.body)
                    }
                    _ => {
                        dropped += 1;
                        continue;
                    }
                };
                if let Some(b) = b {
                    if bodies.len() < MAX_BODIES {
                        // A spawned well's rim (horizon) is its body's size.
                        let bs = body(b, pos, &icx);
                        if let Some(k) = well {
                            links[k].body = Some(bodies.len());
                            sinks[k].rim = bs.size;
                            sinks[k].ball = if bs.sphere { bs.size } else { 0.0 };
                        }
                        bodies.push(bs);
                    } else {
                        dropped += 1;
                    }
                }
            }
        }
        // Wells pull on each other and merge where their rims touch.
        // `swallow`: a well without a body uses its visible dark core
        // (`lattice.core`) as its rim. Cloned so the scene's own values
        // are evaluated exactly as before.
        let core = match scene.lattice.as_ref() {
            Some(l) if l.core_size > 0.0 && scene.spawners.iter().any(|sp| sp.swallow > 0.0) => Some((l.core_size, eval(&mut l.wells.clone(), &cx))),
            _ => None,
        };
        let swallow: Vec<f32> = scene.spawners.iter().map(|sp| sp.swallow).collect();
        let merges = step_wells(&mut sinks, &mut bodies, &links, well_drift, spawn_runs, Swallow { core, secs: &swallow, t: frame.t }, frame.dt);

        // Emitters with `pull` also act as wells, after the real ones.
        dropped += add_pull_sinks(&mut sinks, &emitters);
        *last_dropped = dropped;

        let c = &mut scene.camera;
        // `moves` turn the authored camera: (angle, elevation, sideways look, roll).
        let turn = match &mut c.moves {
            Some(m) => {
                // Straight across: level, with a full quarter-turn roll.
                let (swing, tilt, shift, roll) = (eval(&mut m.swing, &cx), eval(&mut m.tilt, &cx), eval(&mut m.shift, &cx), eval(&mut m.roll, &cx));
                // Sideways only when the output is wider than tall.
                let across = if cx.aspect > 1.0 { m.across } else { 0.0 };
                moves.turn(swing, tilt, shift, roll, across)
            }
            None => [0.0; 4],
        };
        let mut camera = CameraState {
            projection: c.projection,
            pos: position_turned(&mut c.pos, &cx, positions, turn[0], turn[1]),
            target: anchor(&mut c.target, &cx, positions) + Vec3::X * turn[2],
            fov: eval(&mut c.fov, &cx),
            roll: eval(&mut c.roll, &cx) + turn[3],
            up: Vec3::from(c.up),
            view_scale: 1.0,
        };
        // A plain-point camera has no orbit to add to: turn its offset instead.
        if matches!(c.pos, Position::Cartesian(_)) && (turn[0] != 0.0 || turn[1] != 0.0) {
            camera.pos = camera.target + turn_offset(camera.pos - camera.target, turn[0], turn[1]);
        }
        // The path follows the valley: the camera slides sideways onto the
        // valley floor and turns towards where the valley goes next. Moving
        // the camera (not the world) keeps the grid, particles and bodies
        // all in step: they never move, only the view does.
        if let (Some(land), Some(t)) = (&land, scene.lattice.as_mut().and_then(|l| l.terrain.as_mut())) {
            let steer = eval(&mut t.steer, &cx).clamp(0.0, 2.0);
            let ahead = eval(&mut t.look_ahead, &cx).max(0.1);
            follow_valley(&mut camera.pos, &mut camera.target, land, steer, ahead);
        }
        // `follow` adjusts the authored ("home") shot; without it, nothing changes.
        match &mut c.follow {
            Some(fo) => {
                let settings = FollowSettings {
                    amount: eval(&mut fo.amount, &cx),
                    zoom: [eval(&mut fo.zoom[0], &cx), eval(&mut fo.zoom[1], &cx)],
                    smooth: eval(&mut fo.smooth, &cx),
                };
                apply_follow(&mut camera, &settings, focus, follow_state, frame.dt);
            }
            None => *follow_state = None,
        }
        let d = &mut scene.depth;
        let depth = DepthState {
            fog_density: eval(&mut d.fog_density, &cx).max(0.0),
            fog_color: mixed(d.fog_color, &mut d.fog_mix, &cx),
            size_attenuation: d.size_attenuation,
            bend: eval(&mut scene.world.bend, &cx).max(0.0),
            bend_radius: eval(&mut scene.world.bend_radius, &cx),
            bend_angle: eval(&mut scene.world.bend_angle, &cx),
        };
        let f = &mut scene.fields;
        let fields = FieldsState {
            flow_scale: eval(&mut f.flow_scale, &cx),
            flow_speed: eval(&mut f.flow_speed, &cx),
            flow_strength: eval(&mut f.flow_strength, &cx),
            drag: eval(&mut f.drag, &cx),
            gravity: vec3(&mut f.gravity, &cx),
        };
        let r = &mut scene.render;
        let render = RenderState {
            particle: r.particle.clone(),
            exposure: eval(&mut r.exposure, &cx),
            bloom_intensity: eval(&mut r.bloom_intensity, &cx),
            bloom_threshold: eval(&mut r.bloom_threshold, &cx),
            background: mixed(r.background, &mut r.background_mix, &cx),
        };
        let p = &mut scene.post;
        let post = PostState {
            vignette: eval(&mut p.vignette, &cx),
            chromatic: eval(&mut p.chromatic, &cx),
            grain: eval(&mut p.grain, &cx),
            shake: eval(&mut p.shake, &cx),
        };

        // `lattice.feed`: wells that swallow matter grow finer grid round
        // them (and send faint grains back out, added after `focus` below).
        let feed_spots = match scene.lattice.as_ref().and_then(|l| l.feed.as_ref()) {
            Some(feed) => feed_state.step(feed, &sinks, frame.t, frame.dt),
            None => Vec::new(),
        };
        let feed_plane = scene.lattice.as_ref().and_then(|l| l.feed.as_ref()).filter(|f| f.wide > 0.0).map(|_| feed_state.plane_level());
        // `lattice.core.glow`: which way the matter swirls round the wells
        // (`fluid.spin` turns the flow counter-clockwise round +z).
        let core_spin = match scene.fluid.as_ref() {
            Some(f) if eval(&mut f.spin.clone(), &cx) < 0.0 => -1.0,
            _ => 1.0,
        };
        let mut lattice = scene.lattice.as_mut().map(|l| {
            let intensity = eval(&mut l.intensity, &cx).max(0.0);
            let terrain = match (&land, &mut l.terrain) {
                (Some(land), Some(t)) => Some(TerrainState {
                    land: *land,
                    snow_line: eval(&mut t.snow_line, &cx),
                    low: t.low_color.map(|c| c * intensity),
                    high: t.high_color.map(|c| c * intensity),
                    snow: t.snow_color.map(|c| c * intensity),
                }),
                _ => None,
            };
            let wells = eval(&mut l.wells, &cx);
            let inflow = match &l.feed {
                Some(f) => feed_state.inflow(f, &sinks, wells, frame.t, frame.dt),
                None => Vec::new(),
            };
            LatticeState {
                haze_fade: 0.0,
                spacing,
                color: l.color.map(|c| c * intensity),
                pos: lattice_pos,
                size: [eval(&mut l.size[0], &cx).max(0.0), eval(&mut l.size[1], &cx).max(0.0)],
                wave_amplitude: eval(&mut l.wave_amplitude, &cx),
                wave_speed: eval(&mut l.wave_speed, &cx),
                wavelength: eval(&mut l.wavelength, &cx),
                wells,
                scroll: scroll.0,
                terrain,
                feed: feed_spots.clone(),
                feed_plane,
                inflow,
                thin: l.thin,
                thin_even: l.thin_even,
                core_size: l.core_size,
                core_ring: l.core_ring,
                core_glow: l.core_glow,
                core_lopsided: l.core_lopsided,
                core_width: l.core_width,
                core_fade_grid: l.core_fade_grid,
                core_glow_color: l.well_color,
                core_spin,
                core_fed: if l.core_glow > 0.0 {
                    let eats = l.feed.as_ref().is_some_and(|f| f.radiate > 0.0 && f.give_back > 0.0);
                    sinks.iter().map(|s| (s.key.clone(), feed_state.core_fed(&s.key, (wells * s.strength).clamp(0.0, 0.9) / 0.9, eats))).collect()
                } else {
                    Vec::new()
                },
                // White holes: a gentle hill under each emitter with a `bump`.
                bumps: emitters.iter().filter(|e| e.bump > 0.0).take(crate::lattice::MAX_BUMPS).map(|e| [e.pos.x, e.pos.y, e.bump, 0.0]).collect(),
                // ...and a spike (and an outward push) under each with `spike` / `push`.
                spikes: emitters.iter().filter(|e| e.spike > 0.0 || e.push > 0.0).take(crate::lattice::MAX_BUMPS).map(|e| [e.pos.x, e.pos.y, e.spike, e.push]).collect(),
                hole_tint: l.hole_tint,
                well_color: l.well_color.map(|c| c * intensity),
                spike_color: l.spike_color.map(|c| c * intensity),
            }
        });

        // Palette: the current section's, else `default`, else greys.
        let find = |label: &str| scene.palette.iter().find(|(l, _)| l == label).map(|(_, p)| *p);
        let palette = find(&frame.section_label)
            .or_else(|| find("default"))
            .unwrap_or([[0.002; 3], [0.13; 3], [1.0; 3]]);

        // `container:` (the background haze). Evaluated every frame so its
        // values stay live on the cards; drawn only when it shows.
        let (container, grid_fade) = container_frame(&mut scene.container, &cx, palette, frame, haze_phase);
        if let Some(l) = &mut lattice {
            l.haze_fade = grid_fade;
        }
        // `fractal:` layers, evaluated every frame (live on the card).
        let fractals = scene.fractals.iter_mut().filter_map(|f| fractal_frame(f, &cx, palette)).collect();

        // Measured after everything else, so it is read next frame.
        focus.update(frame.dt, &emitters, &sinks, &vortices, &bodies, &bursts);
        // Radiation from fed wells. Added after `focus`, so the camera never
        // drifts towards these faint grains.
        if let Some(feed) = scene.lattice.as_ref().and_then(|l| l.feed.as_ref()) {
            let like = emitters.iter().find(|e| e.matter == feed.matter).cloned();
            for e in feed_state.radiation(feed, like.as_ref(), frame.t, frame.dt) {
                if emitters.len() < MAX_EMITTERS {
                    emitters.push(e);
                }
            }
        }

        let signals = scene.signals.iter().map(|(n, _)| (n.clone(), signal_values[n])).collect();
        let fluid = scene.fluid.as_mut().map(|f| super::matter::eval_fluid(f, &cx));
        let matter = super::matter::eval_matter(&mut scene.matter, &cx);
        let state = SceneState {
            container,
            fractals,
            formations,
            fluid,
            matter,
            emitters,
            sinks,
            vortices,
            bursts,
            releases,
            merges,
            camera,
            depth,
            fields,
            palette,
            render,
            post,
            lattice,
            bodies,
            signals,
            dropped,
            eat_core: match scene.lattice.as_ref().and_then(|l| l.feed.as_ref()) {
                Some(f) if f.radiate > 0.0 && f.give_back > 0.0 => super::feed::EAT_CORE,
                _ => 0.0,
            },
        };
        // A merged well's mass now belongs to the one that swallowed it (the
        // GPU readback confirms this a frame or two later).
        for (from, into) in &state.merges {
            if let Some(m) = self.masses.remove(from) {
                *self.masses.entry(into.clone()).or_default() += m;
            }
        }
        state
    }
}

/// One `fractal:` this frame; None when its strength is 0 (nothing drawn).
fn fractal_frame(f: &mut Fractal, cx: &Ctx, palette: [[f32; 3]; 3]) -> Option<FractalState> {
    let num = |v: &mut Value| eval(v, cx);
    let state = FractalState {
        kind: f.kind as u32,
        center: [num(&mut f.center[0]), num(&mut f.center[1])],
        // Past ~16 float32 runs out of digits (see fractal.wgsl).
        zoom: num(&mut f.zoom).clamp(-4.0, 20.0),
        rotation: num(&mut f.rotation).to_radians(),
        iterations: num(&mut f.iterations).clamp(1.0, 5000.0),
        c: [num(&mut f.c[0]), num(&mut f.c[1])],
        power: num(&mut f.power).clamp(1.01, 16.0),
        // Default colours: the scene palette, dark -> mid -> highlight.
        colors: if f.colors.is_empty() { palette.to_vec() } else { f.colors.iter().take(MAX_TONES).copied().collect() },
        color_cycle: num(&mut f.color_cycle),
        color_density: num(&mut f.color_density).max(0.0),
        smooth: f.smooth,
        strength: num(&mut f.strength).max(0.0),
        over: f.blend == FractalBlend::Over,
        edge_glow: num(&mut f.edge_glow).max(0.0),
        interior: num(&mut f.interior).clamp(0.0, 1.0),
    };
    (state.strength > 0.0).then_some(state)
}

/// `container:` this frame, and its grid fade (0 when off). Presence:
/// `always` 1, `build` rises with the song (0.04 at the start, 1 at the
/// end), `flash` 0; `flash` is added on top. The drift is integrated so a
/// music-driven speed never jumps the pattern (reset on a backwards seek).
fn container_frame(c: &mut Container, cx: &Ctx, palette: [[f32; 3]; 3], frame: &FrameContext, phase: &mut (f64, f32)) -> (Option<ContainerState>, f32) {
    let strength = eval(&mut c.strength, cx).max(0.0);
    let tones = eval(&mut c.tones, cx).round().clamp(1.0, MAX_TONES as f32) as usize;
    let scale = eval(&mut c.scale, cx).max(0.01);
    let drift = eval(&mut c.drift, cx);
    let softness = eval(&mut c.softness, cx).clamp(0.0, 1.0);
    let grid_fade = eval(&mut c.grid_fade, cx).clamp(0.0, 1.0);
    let flash = eval(&mut c.flash, cx).max(0.0);
    if frame.t < phase.0 {
        phase.1 = (drift / 60.0) * frame.t as f32;
    } else {
        phase.1 += (drift / 60.0) * (frame.t - phase.0) as f32;
    }
    phase.0 = frame.t;
    if strength <= 0.0 {
        return (None, 0.0);
    }
    let base = match c.presence {
        ContainerPresence::Always => 1.0,
        ContainerPresence::Build => 0.04 + 0.96 * cx.grid.song_progress(frame.t).powf(1.3),
        ContainerPresence::Flash => 0.0,
    };
    let presence = (base + flash).min(2.0);
    if presence <= 0.0 {
        return (None, grid_fade);
    }
    // Default tones: the palette's ramp from mid to highlight.
    let ramp = |x: f32| {
        let (a, b, k) = if x < 0.5 { (palette[0], palette[1], x * 2.0) } else { (palette[1], palette[2], x * 2.0 - 1.0) };
        [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * k)
    };
    let colors = (0..tones)
        .map(|k| match c.colors.len() {
            0 => ramp(0.5 + 0.5 * k as f32 / (tones.max(2) - 1) as f32),
            n => c.colors[k % n],
        })
        .collect();
    let state = ContainerState {
        strength: strength * presence,
        tones: colors,
        rainbow: c.rainbow,
        wrap: c.wrap as u32,
        scale,
        phase: phase.1,
        softness,
    };
    (Some(state), grid_fade)
}

/// `camera.follow`'s values for this frame.
struct FollowSettings {
    amount: f32,
    zoom: [f32; 2],
    smooth: f32,
}

/// Move the authored camera towards the focus and zoom in on it.
/// Sorted times of the events that advance a `steps` value.
/// The running total of `input` every `ACC_STEP` seconds from 0 to
/// `duration`: each step adds `input * ACC_STEP` (a bare `hits:` adds each
/// hit's strength once instead) and first lets the old total leak by
/// `decay` per second. The input is replayed from the start with fresh
/// operator state on a fixed step, so the result is the same every time.
pub(crate) fn accumulate_table(input: &Value, decay: f32, analysis: &Analysis, grid: &Grid, duration: f64) -> Vec<f32> {
    let mut input = input.clone();
    let per_hit = matches!(input.source, Source::Hits(_)) && input.ops.is_empty();
    let keep = (-decay * ACC_STEP as f32).exp();
    let (empty, notes, masses) = (HashMap::new(), HashMap::new(), HashMap::new());
    // Only sample what the input reads (much faster than a full frame per
    // step: a long song is ~45 000 steps).
    let (mut names, mut voices) = (Vec::new(), Vec::new());
    super::validate::walk(&input, &mut |w| match &w.source {
        Source::Signal(n) => names.push(n.clone()),
        Source::Hits(v) => voices.push(v.clone()),
        _ => {}
    });
    let index: std::sync::Arc<HashMap<String, usize>> =
        std::sync::Arc::new(names.iter().enumerate().map(|(i, n)| (n.clone(), i)).collect());
    let n = (duration.max(0.0) / ACC_STEP).ceil() as usize + 1;
    let mut table = Vec::with_capacity(n);
    table.push(0.0);
    let mut total = 0.0f32;
    let mut frame = FrameContext { dt: ACC_STEP as f32, playing: true, signal_index: index, ..Default::default() };
    for i in 1..n {
        let (t0, t) = ((i - 1) as f64 * ACC_STEP, i as f64 * ACC_STEP);
        frame.t = t;
        frame.signals.clear();
        frame.signals.extend(names.iter().map(|n| analysis.signals.get(n).map_or(0.0, |s| s.sample(t, 0))));
        // Events in (t0, t], so each counts in exactly one step.
        frame.events.clear();
        for v in &voices {
            for e in analysis.events_between(v, t0, t) {
                frame.events.push(crate::frame::FiredEvent { voice: v.clone(), time_s: e.time_s, strength: e.strength, pitch_hz: e.pitch_hz });
            }
        }
        let section = analysis.section_at(t);
        frame.section_changed = section != frame.section_index;
        if frame.section_changed {
            frame.section_label = section.map(|k| analysis.manifest.sections[k].label.clone()).unwrap_or_default();
        }
        frame.section_index = section;
        let cx = Ctx {
            frame: &frame,
            grid,
            scene_signals: &empty,
            notes: &notes,
            velocity: 0.0,
            aspect: 16.0 / 9.0,
            inst: None,
            masses: &masses,
            land: None,
        };
        let x = eval(&mut input, &cx);
        total = total * keep + if per_hit { x } else { x * ACC_STEP as f32 };
        table.push(total);
    }
    table
}

/// `on: <signal>` (spawners): a possible trigger every `SIGNAL_STEP` s while
/// the signal's average over the last `SIGNAL_WINDOW` s is at or above
/// `threshold` (strength 1). Pure over the analysis, so seeks, `--snapshot`
/// and `--video` agree.
pub(crate) fn signal_triggers(analysis: &Analysis, name: &str, threshold: f32, duration: f64) -> Vec<(f64, f32)> {
    use crate::scene_file::model::{SIGNAL_STEP, SIGNAL_WINDOW};
    let Some(sig) = analysis.signals.get(name) else { return Vec::new() };
    let n = (duration / SIGNAL_STEP).floor() as usize;
    let w = (SIGNAL_WINDOW / SIGNAL_STEP).round() as usize;
    let vals: Vec<f32> = (0..=n).map(|i| sig.sample(i as f64 * SIGNAL_STEP, 0)).collect();
    let (mut sum, mut out) = (0.0f64, Vec::new());
    for i in 0..vals.len() {
        sum += vals[i] as f64;
        if i >= w {
            sum -= vals[i - w] as f64;
        }
        // A full window first: the opening samples alone are no passage.
        if i + 1 >= w && sum / w as f64 >= threshold as f64 {
            out.push((i as f64 * SIGNAL_STEP, 1.0));
        }
    }
    out
}

pub(crate) fn step_times(g: &Grid, duration: f64, events: &HashMap<String, Vec<(f64, f32)>>, on: &SpawnOn, threshold: f32) -> Vec<f64> {
    let mut times: Vec<f64> = match on {
        SpawnOn::Voice(v) => events.get(v).map_or_else(Vec::new, |evs| evs.iter().filter(|e| e.1 >= threshold).map(|e| e.0).collect()),
        SpawnOn::Beat => g.beat_times(false, duration),
        SpawnOn::Bar => g.beat_times(true, duration),
        // A section *change*: the first section's start is not one.
        SpawnOn::Section => g.section_starts().into_iter().filter(|&t| t > 0.0).collect(),
        // Rejected by validation for `steps` (spawners only).
        SpawnOn::Signal(_) => Vec::new(),
    };
    times.sort_by(f64::total_cmp);
    times
}

fn apply_follow(camera: &mut CameraState, f: &FollowSettings, focus: &Focus, state: &mut Option<(Vec3, f32)>, dt: f32) {
    let home_target = camera.target;
    let offset = camera.pos - home_target;
    // Half the height visible at the target in the home shot.
    let home_half = match camera.projection {
        Projection::Perspective => offset.length() * (camera.fov.clamp(1.0, 170.0).to_radians() * 0.5).tan(),
        Projection::Orthographic => 1.0,
    };
    let amount = f.amount.clamp(0.0, 1.0);
    let want_target = home_target.lerp(focus.centre, amount);
    // How far the focus centre stays from the target when amount < 1.
    let off = (focus.centre - want_target).length();
    let [zoom_in, home] = f.zoom.map(|z| z.max(0.01));
    let want_zoom = follow_zoom(zoom_in, home, focus.activity, focus.spread, off, home_half);

    // Ease towards the wanted shot; snap on the first frame.
    let k = smooth_k(dt, f.smooth);
    let (target, zoom) = match *state {
        Some((t, z)) => (t.lerp(want_target, k), z + (want_zoom - z) * k),
        None => (want_target, want_zoom),
    };
    *state = Some((target, zoom));

    camera.target = target;
    match camera.projection {
        // Same viewing direction, distance scaled.
        Projection::Perspective => camera.pos = target + offset * zoom,
        // Ortho: slide along with the target and shrink the view box instead.
        Projection::Orthographic => {
            camera.pos = target + offset;
            camera.view_scale = zoom;
        }
    }
}

/// Evaluate an emitter at `pos`; its burst events go to `bursts`.
fn emitter_state(
    e: &mut Emitter,
    pos: Vec3,
    index: usize,
    cx: &Ctx,
    positions: &HashMap<String, Vec3>,
    bursts: &mut Vec<Burst>,
) -> EmitterState {
    let direction = match &mut e.direction {
        Direction::Any => Vec3::ZERO,
        Direction::Towards(a) => (anchor(a, cx, positions) - pos).normalize_or_zero(),
        Direction::Angle(v) => {
            let a = eval(v, cx).to_radians();
            Vec3::new(a.cos(), a.sin(), 0.0)
        }
        Direction::Vector(xyz) => vec3(xyz, cx).normalize_or_zero(),
    };
    if let Some(b) = &mut e.bursts {
        for ev in cx.frame.events.iter().filter(|ev| ev.voice == b.on) {
            let bcx = Ctx { velocity: ev.strength, ..*cx };
            bursts.push(Burst {
                emitter: index,
                count: eval(&mut b.count, &bcx).round().max(0.0) as u32,
                velocity: ev.strength,
                pitch: ev
                    .pitch_hz
                    .filter(|hz| *hz > 0.0)
                    .map(|hz| ((69.0 + 12.0 * (hz / 440.0).log2()).rem_euclid(12.0) / 12.0) as f32),
            });
        }
    }
    EmitterState {
        id: e.id.clone(),
        pos,
        rate: eval(&mut e.rate, cx).max(0.0),
        direction,
        spread: eval(&mut e.spread, cx),
        speed: [eval(&mut e.speed[0], cx), eval(&mut e.speed[1], cx)],
        life: [eval(&mut e.life[0], cx), eval(&mut e.life[1], cx)],
        size: eval(&mut e.size, cx),
        weight: eval(&mut e.weight, cx).max(0.0),
        pull: eval(&mut e.pull, cx),
        pull_radius: eval(&mut e.pull_radius, cx).max(0.0),
        color: hsvi(&mut e.color, cx),
        shape: e.shape,
        grounded: e.grounded,
        matter: e.matter.clone(),
        bump: eval(&mut e.bump, cx).max(0.0),
        spike: eval(&mut e.spike, cx).max(0.0),
        push: eval(&mut e.push, cx).clamp(0.0, 1.0),
        deflect: eval(&mut e.deflect, cx).max(0.0),
        deflect_radius: eval(&mut e.deflect_radius, cx).max(0.01),
    }
}

/// A fixed sink's values see its own mass as `{ from: mass }`.
fn sink_ctx<'a>(cx: &Ctx<'a>, id: &str) -> Ctx<'a> {
    let mass = cx.masses.get(id).copied().unwrap_or(0.0);
    Ctx { inst: Some(Inst { mass, ..Inst::default() }), ..*cx }
}

fn sink_state(s: &mut Sink, pos: Vec3, cx: &Ctx, key: String) -> SinkState {
    SinkState {
        id: s.id.clone(),
        key,
        pos,
        strength: eval(&mut s.strength, cx),
        radius: eval(&mut s.radius, cx).max(0.0),
        absorb: s.absorb,
        hold: eval(&mut s.hold, cx).max(0.1),
        attract: eval(&mut s.attract, cx),
        merge: s.merge,
        rim: 0.0,  // the body's size, filled in by the caller
        ball: 0.0, // likewise, when the body is a sphere
        mass: cx.inst.map_or(0.0, |i| i.mass),
        disc: s.disc,
        fade: 1.0,
    }
}

/// `swallow` settings for `step_wells`.
struct Swallow<'a> {
    /// `lattice.core` size and `lattice.wells`, if the dark cores are on
    /// and some spawner swallows.
    core: Option<(f32, f32)>,
    /// Each spawner's `swallow` (seconds; 0 = off).
    secs: &'a [f32],
    t: f64,
}

/// Which entity a real well came from (see `step_wells`).
#[derive(Debug, Clone, Copy)]
enum WellOwner {
    /// Index into `scene.sinks`.
    Authored(usize),
    /// (spawner index, instance index).
    Spawned(usize, usize),
}

#[derive(Debug, Clone, Copy)]
struct WellLink {
    owner: WellOwner,
    /// Index of its body in this frame's `bodies`, if it has one.
    body: Option<usize>,
}

impl Default for WellLink {
    fn default() -> Self {
        WellLink { owner: WellOwner::Authored(0), body: None }
    }
}

/// Run the well step (`wells::step`) on this frame's real wells, then apply
/// it: move wells and their bodies by the new drift, remember the drift,
/// and drop merged-away wells (their spawned instance ends early). Returns
/// the merges as (gone key, survivor key) for the GPU hand-over.
fn step_wells(
    sinks: &mut Vec<SinkState>,
    bodies: &mut Vec<BodyState>,
    links: &[WellLink; MAX_SINKS],
    well_drift: &mut [Vec3],
    runs: &mut [SpawnerRun],
    sw: Swallow,
    dt: f32,
) -> Vec<(String, String)> {
    let n = sinks.len().min(MAX_SINKS);
    // Opt-in: costs nothing unless some well attracts or merges.
    if !sinks[..n].iter().any(|s| s.attract != 0.0 || s.merge) {
        return Vec::new();
    }
    let mut ws = [Well::default(); MAX_SINKS];
    for (k, s) in sinks[..n].iter().enumerate() {
        let (drift, spawned) = match links[k].owner {
            WellOwner::Authored(i) => (well_drift[i], false),
            WellOwner::Spawned(a, b) => (runs[a].instances[b].drift, true),
        };
        // `s.pos` already has the drift in it; the step wants it apart.
        ws[k] = Well { pos: s.pos - drift, drift, strength: s.strength, rim: s.rim, mass: s.mass, attract: s.attract, merge: s.merge, spawned, gone_into: None };
        if let WellOwner::Spawned(a, b) = links[k].owner
            && sw.secs[a] > 0.0
        {
            if runs[a].instances[b].swallowed.is_some() {
                // Already on its way in: out of the game (no pull, no rim).
                (ws[k].attract, ws[k].merge, ws[k].rim) = (0.0, false, 0.0);
            } else if let (0.0, Some((size, lw))) = (s.rim, sw.core) {
                // No body: its horizon is the dark core drawn for it
                // (as `lattice::add_cores` sizes it).
                ws[k].rim = size * (lw * s.strength).clamp(0.0, 0.9) * s.radius.max(1e-3);
            }
        }
    }
    wells::step(&mut ws[..n], dt);
    // `swallow`: a new merge of a swallow well does not remove it yet; it
    // starts being drawn in, and a spawned survivor starts growing.
    let mut finished = [false; MAX_SINKS];
    for k in 0..n {
        let WellOwner::Spawned(a, b) = links[k].owner else { continue };
        if sw.secs[a] <= 0.0 {
            continue;
        }
        if let Some(into) = ws[k].gone_into {
            ws[k].gone_into = None;
            ws[k].mass = sinks[k].mass;
            if let WellOwner::Spawned(c, d) = links[into].owner {
                ws[into].mass -= sinks[k].mass;
                let (rb, rs) = (sinks[into].radius, sinks[k].radius);
                let g = Grow { t0: sw.t, strength: sinks[k].strength, radius: (rb * rb + rs * rs).sqrt() - rb };
                runs[c].instances[d].grows.push(g);
            } else {
                ws[into].mass -= sinks[k].mass;
            }
            runs[a].instances[b].swallowed = Some(Swallowed { t0: sw.t, into: sinks[into].key.clone() });
            if std::env::var_os("MUSIXVID_LOG_SWALLOW").is_some() {
                eprintln!("[swallow] t={:.2} {} -> {}", sw.t, sinks[k].key, sinks[into].key);
            }
        }
    }
    // Wells being swallowed glide from their own path into the survivor's
    // centre; when done they go (and hand their matter over).
    for k in 0..n {
        let WellOwner::Spawned(a, b) = links[k].owner else { continue };
        let Some(s) = runs[a].instances[b].swallowed.clone() else { continue };
        let u = ((sw.t - s.t0) / sw.secs[a].max(1e-3) as f64).clamp(0.0, 1.0) as f32;
        let e = u * u * (3.0 - 2.0 * u);
        if let Some(j) = (0..n).find(|&j| j != k && sinks[j].key == s.into) {
            let target = ws[j].at();
            ws[k].drift += (target - ws[k].at()) * e;
            if u >= 1.0 {
                ws[j].mass += sinks[k].mass;
                ws[k].gone_into = Some(j);
            }
        } else if u >= 1.0 {
            // Its survivor is gone already: it just vanishes, shrunk to nothing.
            finished[k] = true;
        }
    }

    let mut merges = Vec::new();
    for k in 0..n {
        let w = ws[k];
        match links[k].owner {
            WellOwner::Authored(i) => well_drift[i] = w.drift,
            WellOwner::Spawned(a, b) => {
                let inst = &mut runs[a].instances[b];
                // A swallowed well's glide is not kept as drift (it is
                // redone from its own path each frame).
                if inst.swallowed.is_none() {
                    inst.drift = w.drift;
                }
                inst.merged = w.gone_into.is_some() || finished[k];
            }
        }
        sinks[k].pos = w.at();
        sinks[k].mass = w.mass;
        if let Some(b) = links[k].body {
            bodies[b].pos = w.at();
        }
        if let Some(into) = w.gone_into {
            merges.push((sinks[k].key.clone(), sinks[into].key.clone()));
        }
    }
    // Remove the merged ones, last first so the earlier indices stay valid
    // (body indices grow with the well index, so the same holds for them).
    for k in (0..n).rev() {
        if ws[k].gone_into.is_some() || finished[k] {
            sinks.remove(k);
            if let Some(b) = links[k].body {
                bodies.remove(b);
            }
        }
    }
    merges
}

/// Append one implicit, non-swallowing sink per emitter with a `pull`, so
/// particles near it are drawn in. WHY here and not on the GPU: the
/// particle shader already knows how sinks pull, so an emitter that pulls
/// is simply "one more sink" at its position.
/// The GPU holds `MAX_SINKS`: real sinks keep their slots, then the
/// strongest pulls win. Returns how many pulls did not fit.
/// One `formation:` figure for a newly spawned instance: shape, size,
/// count and brightness from the hit; seeded by the instance, so repeatable.
fn formation_burst(f: &super::model::Formation, e: &EmitterState, iv: &super::eval::Inst, grid: &Grid, t: f64) -> crate::formation::FormationBurst {
    use crate::formation::Rng;
    let mut rng = Rng::new(((iv.seed.to_bits() as u64) << 32) | iv.seed2.to_bits() as u64);
    let shapes = crate::formation::expand(&f.shapes);
    let shape = shapes[((rng.next() * shapes.len() as f32) as usize).min(shapes.len() - 1)].to_string();
    let v = iv.strength.clamp(0.0, 1.0);
    // Somewhere off the middle, never on it: between half and all of `off_centre`.
    let a = rng.next() * std::f32::consts::TAU;
    let r = f.off_centre * rng.range(0.5, 1.0);
    let rgb = crate::scene::hsv_to_rgb(e.color.hue, e.color.sat, e.color.value);
    let bright = e.color.intensity.max(0.0) * (1.0 - f.faint) * (0.4 + 0.6 * v);
    let b = grid.beat_pos(t);
    crate::formation::FormationBurst {
        shape,
        seed: rng.next().to_bits() as u64 ^ ((iv.seed.to_bits() as u64) << 20),
        count: (f.count * (0.35 + 0.65 * v)).round().max(1.0) as u32,
        size: f.size * (0.6 + 0.4 * v),
        screen: [r * a.cos(), r * a.sin()],
        hold_s: (grid.time_at_beat(b + f.hold as f64) - t).max(0.0) as f32,
        speed: f.speed,
        scatter: f.scatter,
        spread: f.spread,
        color: rgb.map(|c| c * bright),
        point_size: e.size.max(0.0),
        life: e.life,
        look: e.shape.gpu_id(),
        edge: f.edge,
        fuzz: f.fuzz,
        weight: e.weight,
        grounded: e.grounded,
        matter: e.matter.clone(),
    }
}

/// Advance a scroll phase (in lines) by `lines_per_beat` over `beats`,
/// wrapped into 0..1. WHY wrap at one line: shifting the grid by a whole
/// spacing looks exactly the same, so the drift looks endless while the
/// number stays small (no precision loss after hours of playing).
fn scroll_step(phase: f32, lines_per_beat: f32, beats: f32) -> f32 {
    (phase + lines_per_beat * beats).rem_euclid(1.0)
}

/// The land's offset (scene units) after this frame. `beats` is None on the
/// first frame. WHY not clamped like the line scroll: with a steady scroll
/// speed and spacing this stays exactly `speed * spacing * beat position`,
/// so the land depends only on the playhead (a seek lands on the right
/// spot). A scroll speed that follows the music is summed frame by frame,
/// so after a seek it is only approximately where a straight play would be.
fn travel_step(was: Option<[f64; 2]>, lines_per_beat: [f32; 2], spacing: f32, beat_now: f64, beats: Option<f64>) -> [f64; 2] {
    let per_beat = lines_per_beat.map(|r| r as f64 * spacing.max(0.005) as f64);
    match (was, beats) {
        (Some(w), Some(b)) => [w[0] + per_beat[0] * b, w[1] + per_beat[1] * b],
        _ => per_beat.map(|p| p * beat_now),
    }
}

/// Put the camera on the valley floor and turn it into the bends: slide it
/// (and what it looks at) sideways to the valley's centre under it, then
/// swing the look towards the valley `ahead` units further on. `steer` 0 =
/// slide only (looks straight ahead), 1 = looks along the valley.
fn follow_valley(pos: &mut Vec3, target: &mut Vec3, land: &Land, steer: f32, ahead: f32) {
    let here = land.valley_x(pos.y);
    let there = land.valley_x(pos.y + ahead);
    // Sideways per unit forwards that the valley heads in.
    let slope = (there - here) / ahead * steer;
    let forwards = target.y - pos.y;
    pos.x += here;
    target.x += here + slope * forwards;
}

fn add_pull_sinks(sinks: &mut Vec<SinkState>, emitters: &[EmitterState]) -> usize {
    let mut pulls: Vec<&EmitterState> = emitters.iter().filter(|e| e.pull != 0.0).collect();
    // Strongest first (a push, negative pull, counts by its size too).
    pulls.sort_by(|a, b| b.pull.abs().total_cmp(&a.pull.abs()));
    let free = MAX_SINKS.saturating_sub(sinks.len());
    let dropped = pulls.len().saturating_sub(free);
    for e in pulls.into_iter().take(free) {
        let key = format!("{}{}", SinkState::PULL_KEY, e.id);
        sinks.push(SinkState { hold: 1.0, ..SinkState::plain(&e.id, &key, e.pos, e.pull, e.pull_radius) });
    }
    dropped
}

fn vortex_state(v: &mut Vortex, pos: Vec3, cx: &Ctx) -> VortexState {
    VortexState {
        id: v.id.clone(),
        pos,
        strength: eval(&mut v.strength, cx),
        radius: eval(&mut v.radius, cx).max(0.0),
        axis: vec3(&mut v.axis, cx).try_normalize().unwrap_or(Vec3::Z),
    }
}

fn hsvi(c: &mut Color, cx: &Ctx) -> Hsvi {
    Hsvi {
        hue: eval(&mut c.hue, cx),
        sat: eval(&mut c.sat, cx),
        value: eval(&mut c.value, cx),
        intensity: eval(&mut c.intensity, cx),
    }
}

/// A scene colour this frame: plain, or faded towards `mix.to` by `mix.by`.
fn mixed(color: [f32; 3], mix: &mut Option<ColorMix>, cx: &Ctx) -> [f32; 3] {
    match mix {
        Some(m) => ColorMix::blend(color, m.to, eval(&mut m.by, cx)),
        None => color,
    }
}

/// Linear RGB times intensity, from a `{ hue, sat, value, intensity }`.
fn rgb(c: &mut Color, cx: &Ctx) -> [f32; 3] {
    let c = hsvi(c, cx);
    let rgb = hsv_to_rgb(c.hue, c.sat.clamp(0.0, 1.0), c.value.max(0.0));
    let intensity = c.intensity.max(0.0);
    rgb.map(|x| x * intensity)
}

/// Evaluate a body at its entity's position. Values that would break the
/// shape (negative size, < 3 sides) are clamped rather than rejected, since
/// a binding can wander anywhere.
fn body(b: &mut Body, pos: Vec3, cx: &Ctx) -> BodyState {
    let color = rgb(&mut b.color, cx);
    // No trunk colour: the whole plant is `color`, as before.
    let trunk_color = match &mut b.trunk_color {
        Some(t) => rgb(t, cx),
        None => color,
    };
    let sides = eval(&mut b.sides, cx).clamp(if b.shape.is_plant() { 0.0 } else { 3.0 }, 32.0);
    let (variant, morph_variant) = plant_variants(b, sides, cx);
    BodyState {
        shape: b.shape,
        pos,
        sides,
        trunk_color,
        variant,
        morph: eval(&mut b.morph, cx).clamp(0.0, 1.0),
        morph_variant,
        size: eval(&mut b.size, cx).max(0.0),
        rotation: eval(&mut b.rotation, cx),
        color,
        fill: eval(&mut b.fill, cx).max(0.0),
        shade: eval(&mut b.shade, cx).clamp(0.0, 1.0),
        line_width: eval(&mut b.line_width, cx).clamp(0.0, 1.0),
        wobble: eval(&mut b.wobble, cx).max(0.0),
        wobble_speed: eval(&mut b.wobble_speed, cx),
        sphere: b.sphere,
    }
}

/// Which outline a plant draws (its own family) and which outline of the
/// other family `morph` blends towards. Without `variant:` a tree keeps the
/// old rule (sides below 5 = pine, else round) and a cactus is a saguaro.
fn plant_variants(b: &mut Body, sides: f32, cx: &Ctx) -> (u32, u32) {
    if b.shape == Shape::Cloud {
        // A cloud only has its own puff layout (no morph to another family).
        let raw = b.variant.as_mut().map_or(0.0, |v| eval(v, cx));
        return (b.shape.variant_index(raw), 0);
    }
    if !b.shape.is_plant() {
        return (0, 0);
    }
    let raw = match &mut b.variant {
        Some(v) => eval(v, cx),
        None if b.shape == Shape::Tree && sides < 5.0 => 1.0, // pine
        None => 0.0,
    };
    let other_raw = match &mut b.morph_variant {
        Some(v) => eval(v, cx),
        None => raw,
    };
    (b.shape.variant_index(raw), b.shape.other_plant().variant_index(other_raw))
}

/// Where a spawner's new instance would be (`min_gap`): its template's
/// position, evaluated on a copy so no smoothing state is touched.
fn probe_pos(t: &Template, cx: &Ctx, positions: &HashMap<String, Vec3>) -> Option<Vec3> {
    match t {
        Template::Sink(s) => Some(position(&mut s.pos.clone(), cx, positions)),
        Template::Emitter(e) => Some(position(&mut e.pos.clone(), cx, positions)),
        _ => None,
    }
}

fn vec3(xyz: &mut [Value; 3], cx: &Ctx) -> Vec3 {
    Vec3::new(eval(&mut xyz[0], cx), eval(&mut xyz[1], cx), eval(&mut xyz[2], cx))
}

/// A point, or the already-computed position of an entity.
fn anchor(a: &mut Anchor, cx: &Ctx, positions: &HashMap<String, Vec3>) -> Vec3 {
    match a {
        Anchor::Point(xyz) => vec3(xyz, cx),
        Anchor::Entity(id) => positions.get(id).copied().unwrap_or(Vec3::ZERO),
    }
}

/// Resolve a position. Orbits: angle in the plane perpendicular to `axis`
/// (0 deg = +x when the axis is +z), elevation lifts towards the axis.
fn position(p: &mut Position, cx: &Ctx, positions: &HashMap<String, Vec3>) -> Vec3 {
    position_turned(p, cx, positions, 0.0, 0.0)
}

/// `position`, with extra orbit angle and elevation (degrees) for
/// `camera.moves`. Plain points ignore them.
fn position_turned(p: &mut Position, cx: &Ctx, positions: &HashMap<String, Vec3>, d_angle: f32, d_elevation: f32) -> Vec3 {
    match p {
        Position::Cartesian(xyz) => vec3(xyz, cx),
        Position::Land { xyz, valley, ground } => {
            let mut p = vec3(xyz, cx);
            if let Some(land) = cx.land {
                if *valley {
                    p.x += land.valley_x(p.y);
                }
                if *ground {
                    p.z += land.ground(p.x, p.y);
                }
            }
            p
        }
        Position::Orbit { around, radius, angle, elevation, axis } => {
            let centre = anchor(around, cx, positions);
            let r = eval(radius, cx);
            let a = (eval(angle, cx) + d_angle).to_radians();
            let e = (eval(elevation, cx) + d_elevation).to_radians();
            let local = Vec3::new(e.cos() * a.cos(), e.cos() * a.sin(), e.sin()) * r;
            let n = vec3(axis, cx).try_normalize().unwrap_or(Vec3::Z);
            centre + Quat::from_rotation_arc(Vec3::Z, n) * local
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lattice scroll advances by lines per beat and wraps at one line
    /// (both ways), so it looks endless and the number stays small.
    /// The land's offset depends only on the playhead for a steady scroll:
    /// stepping frame by frame or seeking straight there agree.
    #[test]
    fn travel_is_seek_safe_for_a_steady_scroll() {
        let (rate, spacing) = ([0.0, -2.0], 0.125);
        let mut t = travel_step(None, rate, spacing, 0.0, None);
        let mut was = 0.0;
        for i in 1..=500 {
            let now = i as f64 * 0.037;
            t = travel_step(Some(t), rate, spacing, now, Some(now - was));
            was = now;
        }
        let jumped = travel_step(None, rate, spacing, was, None);
        assert!((t[1] - jumped[1]).abs() < 1e-9 && (jumped[1] + 0.25 * was).abs() < 1e-9);
        // A seek back while playing lands in the same place too.
        let back = travel_step(Some(t), rate, spacing, 3.0, Some(3.0 - was));
        assert!((back[1] + 0.75).abs() < 1e-9);
    }

    /// The camera sits on the valley's centre and looks into the bend.
    #[test]
    fn camera_follows_the_valley() {
        let land = Land { terrain: crate::terrain::Terrain::default(), offset: [0.0, -7.0], base_z: 0.0 };
        let start = || (Vec3::new(0.0, -2.4, 0.6), Vec3::new(0.0, 2.0, 0.25));
        let (mut pos, mut target) = start();
        follow_valley(&mut pos, &mut target, &land, 1.0, 4.4);
        assert!((pos.x - land.valley_x(-2.4)).abs() < 1e-6);
        // Looking straight at the valley 4.4 ahead (the target is 4.4 ahead).
        assert!((target.x - land.valley_x(2.0)).abs() < 1e-5);
        let (mut pos, mut target) = start();
        follow_valley(&mut pos, &mut target, &land, 0.0, 4.4);
        assert_eq!(target.x, pos.x); // no steer: slides, looks straight ahead
    }

    #[test]
    fn scroll_wraps_by_one_line() {
        assert!((scroll_step(0.0, 0.5, 1.0) - 0.5).abs() < 1e-6);
        assert!((scroll_step(0.75, 0.5, 1.0) - 0.25).abs() < 1e-6);
        assert!((scroll_step(0.25, -0.5, 1.0) - 0.75).abs() < 1e-6);
        assert!((scroll_step(0.5, 2.0, 0.25) - 0.0).abs() < 1e-6);
        let mut phase = 0.0;
        for _ in 0..10_000 {
            phase = scroll_step(phase, 0.37, 0.1);
            assert!((0.0..1.0).contains(&phase));
        }
    }

    fn pulling(id: &str, pull: f32) -> EmitterState {
        EmitterState {
            id: id.into(),
            pos: Vec3::new(1.0, 2.0, 0.0),
            rate: 0.0,
            direction: Vec3::ZERO,
            spread: 0.0,
            speed: [0.0; 2],
            life: [1.0; 2],
            size: 1.0,
            weight: 1.0,
            pull,
            pull_radius: 0.4,
            color: Hsvi::default(),
            shape: ParticleShape::default(),
            bump: 0.0,
            spike: 0.0,
            push: 0.0,
            deflect: 0.0,
            deflect_radius: 0.3,
            grounded: false,
            matter: String::new(),
        }
    }

    fn real_sink(id: &str) -> SinkState {
        SinkState { absorb: true, ..SinkState::plain(id, id, Vec3::ZERO, 1.0, 0.5) }
    }

    /// An emitter with `pull` becomes a non-swallowing sink at its place;
    /// one without pull adds nothing.
    #[test]
    fn pulling_emitters_become_sinks() {
        let mut sinks = vec![real_sink("w")];
        let dropped = add_pull_sinks(&mut sinks, &[pulling("a", 0.0), pulling("b", 2.0)]);
        assert_eq!(dropped, 0);
        assert_eq!(sinks.len(), 2);
        let s = &sinks[1];
        assert_eq!((s.id.as_str(), s.strength, s.radius, s.absorb), ("b", 2.0, 0.4, false));
        assert_eq!(s.pos, Vec3::new(1.0, 2.0, 0.0));
        assert!(s.is_pull() && !sinks[0].is_pull());
    }

    /// The 8-sink cap: real sinks keep their slots, then the strongest
    /// pulls (by size, pushes too); the rest are counted as dropped.
    #[test]
    fn pull_sinks_respect_the_cap_in_order() {
        let mut sinks: Vec<SinkState> = (0..6).map(|i| real_sink(&format!("w{i}"))).collect();
        let emitters = [pulling("weak", 0.5), pulling("strong", 3.0), pulling("push", -2.0), pulling("mid", 1.0)];
        let dropped = add_pull_sinks(&mut sinks, &emitters);
        assert_eq!(sinks.len(), MAX_SINKS);
        assert_eq!(dropped, 2);
        let ids: Vec<&str> = sinks.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["w0", "w1", "w2", "w3", "w4", "w5", "strong", "push"]);
        // Already full: every pull is dropped, no real sink is moved.
        let mut full: Vec<SinkState> = (0..MAX_SINKS).map(|i| real_sink(&format!("w{i}"))).collect();
        assert_eq!(add_pull_sinks(&mut full, &emitters), 4);
        assert!(full.iter().all(|s| !s.is_pull()));
    }

    fn cam(projection: Projection) -> CameraState {
        CameraState { projection, pos: Vec3::new(0.0, 0.0, 4.0), target: Vec3::ZERO, fov: 45.0, roll: 0.0, up: Vec3::Y, view_scale: 1.0 }
    }

    #[test]
    fn follow_moves_target_and_zooms_within_limits() {
        let mut focus = Focus::default();
        (focus.centre, focus.spread, focus.activity) = (Vec3::new(1.0, 0.0, 0.0), 0.0, 1.0);
        let f = FollowSettings { amount: 0.5, zoom: [0.5, 1.0], smooth: 1.0 };
        let mut state = None;
        let mut c = cam(Projection::Perspective);
        apply_follow(&mut c, &f, &focus, &mut state, 1.0 / 60.0);
        // Half way to the focus, same direction, distance between 0.5x and 1x.
        assert!((c.target - Vec3::new(0.5, 0.0, 0.0)).length() < 1e-5);
        let d = (c.pos - c.target).length();
        assert!((2.0..=4.0).contains(&d), "{d}");
        assert!((c.pos - c.target).normalize().abs_diff_eq(Vec3::Z, 1e-5));

        // Orthographic zooms by view size instead of distance.
        let mut state = None;
        let mut o = cam(Projection::Orthographic);
        apply_follow(&mut o, &f, &focus, &mut state, 1.0 / 60.0);
        assert!((o.pos - o.target).length() - 4.0 < 1e-5);
        assert!((0.5..=1.0).contains(&o.view_scale));
    }

    #[test]
    fn follow_eases_rather_than_jumping() {
        let f = FollowSettings { amount: 1.0, zoom: [0.5, 1.0], smooth: 1.5 };
        let mut state = None;
        let mut c = cam(Projection::Perspective);
        apply_follow(&mut c, &f, &Focus::default(), &mut state, 1.0 / 60.0);
        let mut far = Focus::default();
        far.centre = Vec3::new(1.0, 0.0, 0.0);
        let mut c = cam(Projection::Perspective);
        apply_follow(&mut c, &f, &far, &mut state, 1.0 / 60.0);
        assert!(c.target.x > 0.0 && c.target.x < 0.05, "{}", c.target.x);
    }
}
