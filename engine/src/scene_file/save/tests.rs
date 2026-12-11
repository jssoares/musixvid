use super::lists::apply_list_edit;
use super::*;
use crate::scene_file::{parse_scene, set_number, to_binding};

const DEMO: &str = include_str!("../../../../scenes/lattice-demo/scene.yaml");

fn edit(path: &str) -> EditOrigin {
    EditOrigin { yaml_path: path.into(), line: 0 }
}

/// Change one number, save, and check only that number changed.
#[test]
fn changes_one_number_and_keeps_comments() {
    let (mut scene, _) = parse_scene(DEMO, "scene.yaml").unwrap();
    let path = "lattice.wave.amplitude";
    let v = crate::scene_file::with_value(&mut scene, path, |v| v.path.clone()).unwrap();
    set_number(&mut scene, &format!("{path}.range[1]"), 0.07).unwrap();
    let (out, skipped) = save_edits(DEMO, &scene, [edit(&v)].iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(out.contains("amplitude: { from: level, range: [0, 0.07] }   # ~15 px at 720p, like the original"));
    // Every other line is untouched.
    let changed = DEMO.lines().zip(out.lines()).filter(|(a, b)| a != b).count();
    assert_eq!(changed, 1);
    assert_eq!(DEMO.lines().count(), out.lines().count());
    // And it still loads, with the new number.
    let (mut again, _) = parse_scene(&out, "scene.yaml").unwrap();
    let r = crate::scene_file::with_value(&mut again, path, |v| v.ops.clone()).unwrap();
    assert!(matches!(r[0], Op::Range(_, hi) if (hi - 0.07).abs() < 1e-6));
}

/// Saving with nothing changed leaves the file byte for byte the same.
#[test]
fn unchanged_scene_saves_identically() {
    let (mut scene, _) = parse_scene(DEMO, "scene.yaml").unwrap();
    let mut paths = Vec::new();
    crate::scene_file::for_each_value(&mut scene, &mut |p, _| paths.push(edit(p)));
    let (out, _) = save_edits(DEMO, &scene, paths.iter()).unwrap();
    assert_eq!(out, DEMO);
}

/// A constant turned into a binding: that one field is re-written.
#[test]
fn constant_to_binding_rewrites_one_field() {
    let text = "# top\nrender:\n  exposure: 1.2   # bright\n  bloom_intensity: 0.5\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    crate::scene_file::with_value(&mut scene, "render.exposure", |v| to_binding(v, "mix.rms")).unwrap();
    let (out, _) = save_edits(text, &scene, [edit("render.exposure")].iter()).unwrap();
    assert_eq!(out, "# top\nrender:\n  exposure: { from: mix.rms, range: [1.2, 1.2] }   # bright\n  bloom_intensity: 0.5\n");
}

/// Round-trip through a real file in the shared temp folder.
#[test]
fn round_trip_on_disk() {
    let dir = std::path::Path::new("/mnt/shared/musixvid/tmp");
    if !dir.exists() {
        return;
    }
    let file = dir.join("save-test-scene.yaml");
    std::fs::write(&file, DEMO).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    let (mut scene, _) = parse_scene(&text, "scene.yaml").unwrap();
    crate::scene_file::with_value(&mut scene, "render.exposure", |v| v.source = Source::Const(1.75));
    let (out, _) = save_edits(&text, &scene, [edit("render.exposure")].iter()).unwrap();
    std::fs::write(&file, &out).unwrap();
    let back = std::fs::read_to_string(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(DEMO.matches('#').count(), back.matches('#').count());
    let (mut again, _) = parse_scene(&back, "scene.yaml").unwrap();
    let x = crate::scene_file::with_value(&mut again, "render.exposure", |v| v.source.clone()).unwrap();
    assert_eq!(x, Source::Const(1.75));
}

/// Add a sink, copy one, remove an emitter: the file keeps everything
/// else (comments included) and loads back with the same lists.
#[test]
fn add_duplicate_and_remove_things() {
    let (mut scene, _) = parse_scene(DEMO, "scene.yaml").unwrap();
    let gone = scene.emitters[0].id.clone();
    let first_sink = scene.sinks[0].id.clone();
    let yaml = "- id: new-well\n  pos: [0.1, 0.2, 0]\n  strength: 1.5\n  radius: 0.3\n".to_string();
    let (extra, _) = parse_scene(&format!("sinks:\n{}", yaml.lines().map(|l| format!("  {l}\n")).collect::<String>()), "x").unwrap();
    scene.sinks.push(extra.sinks[0].clone());
    let mut copy = scene.sinks[0].clone();
    copy.id = "copy-well".into();
    scene.sinks.push(copy);
    scene.emitters.remove(0);
    let lists = [
        ListEdit::Add { list: "sinks".into(), yaml },
        ListEdit::Duplicate { list: "sinks".into(), from: first_sink, id: "copy-well".into() },
        ListEdit::Remove { list: "emitters".into(), id: gone.clone() },
    ];
    let (out, skipped) = save_scene_text(DEMO, &scene, &[], &lists).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (again, _) = parse_scene(&out, "scene.yaml").unwrap();
    let ids = |s: &Scene| (s.emitters.iter().map(|e| e.id.clone()).collect::<Vec<_>>(), s.sinks.iter().map(|e| e.id.clone()).collect::<Vec<_>>());
    assert_eq!(ids(&again), ids(&scene));
    assert!(!out.contains(&format!("id: {gone}")));
    // The top-of-file comments are untouched.
    assert_eq!(DEMO.lines().take(5).collect::<Vec<_>>(), out.lines().take(5).collect::<Vec<_>>());
}

/// Spawners: edit their rules and template, add one, remove one; the
/// comments stay.
#[test]
fn spawner_add_edit_remove_keeps_comments() {
    let text = "# my song\nspawners:\n  # the bass wells\n  - id: wells\n    on: bass   # low end\n    threshold: 0.3\n    cooldown: 1beat\n    max: 4\n    life: 8bars\n    make: sink\n    template:\n      pos: [0, 0, 0]\n      strength: 1.5   # pull\n      radius: 0.4\n  - id: gone\n    on: beat\n    life: 1bar\n    make: vortex\n    template:\n      pos: [0, 0, 0]\n      strength: 1\n      radius: 0.5\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    // Edit: rules and the template's size.
    let sp = &mut scene.spawners[0];
    sp.on = SpawnOn::Voice("drums".into());
    sp.threshold = 0.5;
    sp.life = Period::Beats(2.0);
    sp.max = 6;
    let Template::Sink(s) = &mut sp.template else { panic!() };
    s.radius = crate::scene_file::Value::constant(0.7);
    let dirty: Vec<EditOrigin> = ["spawners[0].on", "spawners[0].threshold", "spawners[0].life", "spawners[0].max", "spawners[0].template.radius"].map(edit).to_vec();
    let (out, skipped) = save_scene_text(text, &scene, &dirty, &[]).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(out.contains("on: drums   # low end") && out.contains("# the bass wells") && out.contains("strength: 1.5   # pull"), "{out}");
    let (again, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!(again.spawners[0].on, SpawnOn::Voice("drums".into()));
    assert_eq!((again.spawners[0].threshold, again.spawners[0].max, again.spawners[0].life), (0.5, 6, Period::Beats(2.0)));
    // Add one and remove another.
    let yaml = "- id: sparks\n  on: drums\n  life: 1beat\n  make: vortex\n  template:\n    pos: [0, 0, 0]\n    strength: 2\n".to_string();
    let (extra, _) = parse_scene(&format!("spawners:\n{}", yaml.lines().map(|l| format!("  {l}\n")).collect::<String>()), "x").unwrap();
    scene.spawners.remove(1);
    scene.spawners.push(extra.spawners[0].clone());
    let lists = [ListEdit::Remove { list: "spawners".into(), id: "gone".into() }, ListEdit::Add { list: "spawners".into(), yaml }];
    let (out, skipped) = save_scene_text(text, &scene, &dirty, &lists).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (again, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!(again.spawners.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["wells", "sparks"]);
    assert_eq!(again.spawners[0].max, 6);
    assert!(out.starts_with("# my song\nspawners:\n  # the bass wells\n"), "{out}");
}

/// A list the file doesn't have yet is started at the end.
#[test]
fn add_to_missing_list() {
    let text = "# hi\nrender:\n  exposure: 1\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let yaml = "- id: swirl\n  pos: [0, 0, 0]\n  strength: 1\n  radius: 0.5\n".to_string();
    let (extra, _) = parse_scene(&format!("vortices:\n{}", yaml.lines().map(|l| format!("  {l}\n")).collect::<String>()), "x").unwrap();
    scene.vortices.push(extra.vortices[0].clone());
    let (out, _) = save_scene_text(text, &scene, &[], &[ListEdit::Add { list: "vortices".into(), yaml }]).unwrap();
    assert!(out.starts_with(text));
    let (again, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!(again.vortices.len(), 1);
}

// Two wells; `a` has a blank line in the middle of it.
const BLANKY: &str = "sinks:\n  - id: a\n    pos: [0, 0, 0]\n\n    strength: 1\n    radius: 0.3\n  - id: b\n    pos: [1, 0, 0]\n    strength: 2\n    radius: 0.4\n";

fn sink_ids(text: &str) -> Vec<String> {
    let (scene, _) = parse_scene(text, "scene.yaml").unwrap_or_else(|e| panic!("{e}\n{text}"));
    scene.sinks.iter().map(|s| s.id.clone()).collect()
}

#[test]
fn blank_line_inside_item_remove_and_duplicate() {
    let out = apply_list_edit(BLANKY, &ListEdit::Remove { list: "sinks".into(), id: "a".into() }).unwrap();
    assert_eq!(sink_ids(&out), ["b"]);
    assert!(!out.contains("strength: 1\n") && !out.contains("0.3"), "{out}");
    let out = apply_list_edit(BLANKY, &ListEdit::Duplicate { list: "sinks".into(), from: "a".into(), id: "c".into() }).unwrap();
    assert_eq!(sink_ids(&out), ["a", "b", "c"]);
    let (scene, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!(scene.sinks[2].radius.source, Source::Const(0.3));
}

#[test]
fn duplicate_quoted_ids() {
    for q in ["\"a\"", "'a'"] {
        let text = BLANKY.replace("id: a", &format!("id: {q}"));
        let out = apply_list_edit(&text, &ListEdit::Duplicate { list: "sinks".into(), from: "a".into(), id: "c".into() }).unwrap();
        assert_eq!(sink_ids(&out), ["a", "b", "c"], "{out}");
    }
}

#[test]
fn tiny_floats_and_bool_like_strings() {
    assert_eq!(num(0.00004), "0.00004");
    assert_eq!(num(0.14), "0.14");
    assert_eq!(num(3.0), "3");
    assert_eq!(num(-0.0), "0");
    assert!(!same(&SKind::Num(0.0), &Y::Num(0.000004)));
    for w in ["true", "No", "null", "~", "yes", "off", "1e5", "0x10", ".5"] {
        assert_eq!(quote(w), format!("\"{w}\""));
    }
    assert_eq!(quote("well"), "well");
}

#[test]
fn bad_output_refused_and_write_is_atomic() {
    let dir = std::path::Path::new("/mnt/shared/musixvid/tmp");
    std::fs::create_dir_all(dir).unwrap();
    let file = dir.join("atomic-test-scene.yaml");
    std::fs::write(&file, BLANKY).unwrap();
    assert!(write_checked(&file, "sinks: [ {").is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), BLANKY);
    let new = BLANKY.replace("0.4", "0.5");
    write_checked(&file, &new).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), new);
    assert!(!dir.join(".atomic-test-scene.yaml.saving").exists());
    std::fs::remove_file(&file).unwrap();
}

#[test]
fn disk_change_never_discards_edits() {
    assert_eq!(on_disk_change(0), DiskChange::Reload);
    assert_eq!(on_disk_change(3), DiskChange::Ask(3));
}

#[test]
fn hand_edit_survives_structural_save() {
    // The running scene was loaded before the hand edit (radius 0.3).
    let (mut scene, _) = parse_scene(BLANKY, "scene.yaml").unwrap();
    // Meanwhile someone changed `a`'s radius in the file by hand.
    let on_disk = BLANKY.replace("radius: 0.3", "radius: 0.9");
    // Panel: change `a`'s strength, remove `b`.
    scene.sinks[0].strength = crate::scene_file::Value::constant(5.0);
    scene.sinks.remove(1);
    let lists = [ListEdit::Remove { list: "sinks".into(), id: "b".into() }];
    let (out, skipped) = save_scene_text(&on_disk, &scene, &[edit("sinks[0].strength")], &lists).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(sink_ids(&out), ["a"]);
    assert!(out.contains("radius: 0.9") && out.contains("strength: 5"), "{out}");
}

/// The ♪ toggle on a card slider: the field becomes a binding written in
/// flow style on its one line (comment kept), loads back the same, and
/// toggling off writes the plain number again.
#[test]
fn toggled_field_round_trips() {
    use crate::cards::{read_follow, toggle_follow};
    let text = "sinks:\n  - id: w   # the well\n    pos: [0, 0, 0]\n    strength: 1.5   # pull\n    radius: 0.4\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let path = "sinks[w].strength";
    crate::scene_file::with_value(&mut scene, path, |v| *v = toggle_follow(v, "mix.rms", 4.0)).unwrap();
    let (out, skipped) = save_edits(text, &scene, [edit("sinks[0].strength")].iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(out, "sinks:\n  - id: w   # the well\n    pos: [0, 0, 0]\n    strength: { from: mix.rms, smooth: 0.15, range: [1.5, 3.5] }   # pull\n    radius: 0.4\n");
    let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
    let f = crate::scene_file::with_value(&mut back, path, |v| read_follow(v, 4.0)).unwrap();
    assert_eq!(f.map(|f| (f.signal, f.amount)), Some(("mix.rms".to_string(), 0.5)));
    // Off again: the same text as before.
    crate::scene_file::with_value(&mut back, path, |v| *v = toggle_follow(v, "mix.rms", 4.0)).unwrap();
    let (again, _) = save_edits(&out, &back, [edit("sinks[0].strength")].iter()).unwrap();
    assert_eq!(again, text);
}

/// A field the file leaves out (it used its default) is added as a new line
/// in its block, e.g. an emitter's `pull` or the lattice's `scroll` pair.
#[test]
fn missing_fields_are_added_on_save() {
    let text = "emitters:\n  - id: e\n    pos: [0, 0, 0]   # here\n  - id: f\n    pos: [1, 0, 0]\nlattice:\n  spacing: 0.2\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    set_number(&mut scene, "emitters[e].pull", 2.0).unwrap();
    set_number(&mut scene, "lattice.scroll[1]", 0.5).unwrap();
    let edits = [edit("emitters[0].pull"), edit("lattice.scroll[0]"), edit("lattice.scroll[1]")];
    let (out, skipped) = save_edits(text, &scene, edits.iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(
        out,
        "emitters:\n  - id: e\n    pos: [0, 0, 0]   # here\n    pull: 2\n  - id: f\n    pos: [1, 0, 0]\nlattice:\n  spacing: 0.2\n  scroll: [0, 0.5]\n"
    );
    parse_scene(&out, "scene.yaml").unwrap();
}

/// A stereo drift (centred binding: scale + offset) inside a position list
/// saves and loads back as the card wrote it.
#[test]
fn centred_follow_round_trips_in_a_list() {
    use crate::cards::{Follow, follow_value, read_follow};
    let text = "lattice:\n  pos: [0.1, 0, -0.3]   # behind\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let f = Follow { signal: "mix.pan".into(), amount: 0.5, smooth: 0.3 };
    let yaml_path = crate::scene_file::with_value(&mut scene, "lattice.pos.x", |v| {
        let path = v.path.clone();
        *v = follow_value(0.1, &f, 1.0);
        v.path = path.clone();
        path
    })
    .unwrap();
    let (out, skipped) = save_edits(text, &scene, [edit(&yaml_path)].iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(out, "lattice:\n  pos: [{ from: mix.pan, smooth: 0.3, scale: 0.5, offset: 0.1 }, 0, -0.3]   # behind\n");
    let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!(crate::scene_file::with_value(&mut back, "lattice.pos.x", |v| read_follow(v, 1.0)).unwrap(), Some(f));
}

/// `accumulate` (with `decay`) saves back in the form the parser reads.
#[test]
fn accumulate_saves_back_as_written() {
    let text = "render:\n  exposure: { accumulate: { hits: bass }, decay: 0.2, scale: 0.1 }\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let flow = crate::scene_file::with_value(&mut scene, "render.exposure", |v| value_y(v).to_flow()).unwrap();
    assert_eq!(flow, "{ accumulate: { hits: bass }, decay: 0.2, scale: 0.1 }");
}

/// The Land card: "Turn on" writes the whole `terrain:` block (with any
/// sliders moved since), and a later slider edit changes just its number.
#[test]
fn terrain_block_round_trip() {
    let text = "lattice:\n  spacing: 0.2   # grid\n  scroll: [0, -2]\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    scene.lattice.as_mut().unwrap().terrain = Some(Terrain::default());
    set_number(&mut scene, "lattice.terrain.height", 2.0).unwrap();
    scene.lattice.as_mut().unwrap().terrain.as_mut().unwrap().low_color = [0.0, 1.0, 0.0];
    let edits = [edit("lattice.terrain"), edit("lattice.terrain.height"), edit("lattice.terrain.low_color")];
    let (out, skipped) = save_edits(text, &scene, edits.iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}\n{out}");
    assert!(out.contains("# grid") && out.contains("  terrain: { height: 2,"), "{out}");
    let (mut again, _) = parse_scene(&out, "scene.yaml").unwrap();
    let t = again.lattice.as_ref().unwrap().terrain.clone().unwrap();
    assert_eq!(t.low_color, [0.0, 1.0, 0.0]);
    assert_eq!(t.height.source, Source::Const(2.0));
    assert_eq!(t.steer.source, Source::Const(0.7));

    // A second save: one slider, only its number changes.
    set_number(&mut again, "lattice.terrain.wind", 2.5).unwrap();
    let (out2, skipped) = save_edits(&out, &again, [edit("lattice.terrain.wind")].iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(out2, out.replace("wind: 1,", "wind: 2.5,"));
}

/// `valley:` / `ground:` positions keep their own keys when saved.
#[test]
fn land_position_saves_under_its_own_keys() {
    let text = "emitters:\n  - id: e\n    pos: { valley: 0.3, y: 2, ground: 0.1 }\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    assert!(matches!(scene.emitters[0].pos, Position::Land { valley: true, ground: true, .. }));
    set_number(&mut scene, "emitters[e].pos.valley", -0.4).unwrap();
    let (out, skipped) = save_edits(text, &scene, [edit("emitters[0].pos.valley")].iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(out, text.replace("0.3", "-0.4"));
}

/// `camera.up` (the Camera card's "Up is" choice) is added when missing,
/// changed in place when present, and loads back the same.
#[test]
fn camera_up_round_trips() {
    let text = "camera:\n  fov: 60   # wide\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    assert_eq!(scene.camera.up, [0.0, 1.0, 0.0]);
    scene.camera.up = [0.0, 0.0, 1.0];
    let (out, skipped) = save_edits(text, &scene, [edit("camera.up")].iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(out, "camera:\n  fov: 60   # wide\n  up: [0, 0, 1]\n");
    let (mut again, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!(again.camera.up, [0.0, 0.0, 1.0]);
    again.camera.up = [0.0, 1.0, 0.0];
    let (back, _) = save_edits(&out, &again, [edit("camera.up")].iter()).unwrap();
    assert_eq!(back, "camera:\n  fov: 60   # wide\n  up: [0, 1, 0]\n");
}

/// The emitter's "Stays on the land" checkbox: added when the file leaves
/// `grounded` out, flipped in place after that, and read back the same.
#[test]
fn grounded_checkbox_saves_and_loads() {
    let text = "emitters:\n  - id: river\n    pos: [0, 0, 0]   # here\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    assert!(!scene.emitters[0].grounded);
    scene.emitters[0].grounded = true;
    let (out, skipped) = save_edits(text, &scene, [edit("emitters[0].grounded")].iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(out, "emitters:\n  - id: river\n    pos: [0, 0, 0]   # here\n    grounded: true\n");
    let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert!(back.emitters[0].grounded);
    back.emitters[0].grounded = false;
    let (again, _) = save_edits(&out, &back, [edit("emitters[0].grounded")].iter()).unwrap();
    assert_eq!(again, "emitters:\n  - id: river\n    pos: [0, 0, 0]   # here\n    grounded: false\n");
}

/// `lattice.hole_tint` and its two colours (Grid card) are added on save
/// and load back as set; default off with palette colours.
#[test]
fn hole_tint_saves_and_loads() {
    let text = "lattice:\n  spacing: 0.2\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let l = scene.lattice.as_mut().unwrap();
    assert_eq!(l.hole_tint, 0.0);
    assert_eq!(hex(&l.well_color), Y::Str("#ffb070".into()));
    assert_eq!(hex(&l.spike_color), Y::Str("#e8f0ff".into()));
    l.hole_tint = 0.5;
    l.well_color = crate::scene_file::parse_value::parse_hex("#ff9050").unwrap();
    let edits = [edit("lattice.hole_tint"), edit("lattice.well_color")];
    let (out, skipped) = save_edits(text, &scene, edits.iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(out, "lattice:\n  spacing: 0.2\n  well_color: \"#ff9050\"\n  hole_tint: 0.5\n");
    let (back, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!(back.lattice.unwrap().hole_tint, 0.5);
}

/// The matter shading keys (Scene card) are added on save and load back as
/// set; default off. And each one's Reset puts the original back.
#[test]
fn matter_shading_saves_and_loads() {
    let text = "fluid:\n  carry: 1\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let f = scene.fluid.as_ref().unwrap();
    assert_eq!(f.doppler.source, Source::Const(0.0));
    assert_eq!(f.glow_cap.source, Source::Const(0.0));
    assert_eq!(f.horizon_fade.source, Source::Const(0.0));
    let mut edits = Vec::new();
    for (key, x) in [("doppler", 0.6), ("doppler_speed", 0.8), ("horizon_fade", 0.7), ("horizon_end", 9.0), ("glow_cap", 0.5)] {
        let path = format!("fluid.{key}");
        let p = crate::scene_file::with_value(&mut scene, &path, |v| {
            v.source = Source::Const(x);
            v.path.clone()
        })
        .unwrap();
        assert_eq!(p, path);
        edits.push(edit(&path));
    }
    let (out, skipped) = save_edits(text, &scene, edits.iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
    let f = back.fluid.as_ref().unwrap();
    assert_eq!(f.doppler.source, Source::Const(0.6));
    assert_eq!(f.doppler_speed.source, Source::Const(0.8));
    assert_eq!(f.horizon_fade.source, Source::Const(0.7));
    assert_eq!(f.horizon_end.source, Source::Const(9.0));
    assert_eq!(f.glow_cap.source, Source::Const(0.5));
    // Reset (Scene card): back to the original's (off).
    let (orig, _) = parse_scene(text, "scene.yaml").unwrap();
    for key in crate::scene_file::reset::SHADE_KEYS {
        crate::scene_file::reset::restore_scene(&mut back, &orig, key).unwrap();
    }
    assert_eq!(back.fluid.unwrap().doppler.source, Source::Const(0.0));
}

/// The `world:` saddle keys (Scene card) are added on save and load back as
/// set; default flat. Reset ("world") puts the original back.
#[test]
fn world_bend_saves_and_loads() {
    let text = "depth:\n  size_attenuation: true\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    assert_eq!(scene.world.bend.source, Source::Const(0.0));
    let mut edits = Vec::new();
    for (key, x) in [("bend", 0.8), ("bend_radius", 120.0), ("bend_angle", 30.0)] {
        let path = format!("world.{key}");
        let p = crate::scene_file::with_value(&mut scene, &path, |v| {
            v.source = Source::Const(x);
            v.path.clone()
        })
        .unwrap();
        assert_eq!(p, path);
        edits.push(edit(&path));
    }
    let (out, skipped) = save_edits(text, &scene, edits.iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!(back.world.bend.source, Source::Const(0.8));
    assert_eq!(back.world.bend_radius.source, Source::Const(120.0));
    assert_eq!(back.world.bend_angle.source, Source::Const(30.0));
    let (orig, _) = parse_scene(text, "scene.yaml").unwrap();
    crate::scene_file::reset::restore_scene(&mut back, &orig, "world").unwrap();
    assert_eq!(back.world.bend.source, Source::Const(0.0));
    crate::scene_file::reset::restore_scene(&mut back, &orig, "").unwrap();
    assert_eq!(back.world, orig.world);
}

/// `container:` (Background haze card): turned on in a file without the
/// block, it is added whole; a later choice edit lands in the block.
#[test]
fn container_saves_and_loads() {
    let text = "depth:\n  size_attenuation: true\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    assert_eq!(scene.container, Container::default());
    scene.container.strength.source = Source::Const(0.05);
    scene.container.wrap = ContainerWrap::AboveBelow;
    scene.container.colors = vec![[0.0, 0.0, 1.0]];
    let (out, skipped) = save_edits(text, &scene, [edit("container")].iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!(back.container.strength.source, Source::Const(0.05));
    assert_eq!(back.container.wrap, ContainerWrap::AboveBelow);
    assert_eq!(back.container.colors.len(), 1);
    back.container.presence = ContainerPresence::Build;
    back.container.rainbow = true;
    let (out2, skipped) = save_edits(&out, &back, [edit("container.presence"), edit("container.rainbow")].iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (again, _) = parse_scene(&out2, "scene.yaml").unwrap();
    assert_eq!(again.container.presence, ContainerPresence::Build);
    assert!(again.container.rainbow);
    // A plain value edit into a file with no block adds the block.
    let (mut s2, _) = parse_scene(text, "scene.yaml").unwrap();
    s2.container.drift.source = Source::Const(1.5);
    let (out3, skipped) = save_edits(text, &s2, [edit("container.drift")].iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(parse_scene(&out3, "scene.yaml").unwrap().0.container.drift.source, Source::Const(1.5));
}

#[test]
fn feed_give_back_saves_and_loads() {
    let text = "lattice:\n  spacing: 0.1\n  feed:\n    radiate: 0\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let orig = scene.clone();
    assert_eq!(scene.lattice.as_ref().unwrap().feed.as_ref().unwrap().give_back, 0.1);
    let f = scene.lattice.as_mut().unwrap().feed.as_mut().unwrap();
    f.give_back = 0.25;
    f.radiate = 400.0;
    let edits = [edit("lattice.feed.give_back"), edit("lattice.feed.radiate")];
    let (out, skipped) = save_edits(text, &scene, edits.iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
    let f = back.lattice.as_ref().unwrap().feed.as_ref().unwrap();
    assert_eq!((f.give_back, f.radiate), (0.25, 400.0), "{out}");
    crate::scene_file::reset::restore_scene(&mut back, &orig, "lattice").unwrap();
    assert_eq!(back.lattice, orig.lattice);
}

/// `formation:` settings edited on a spawner's card are saved; a scene
/// without one gets no `formation` lines.
#[test]
fn formation_saves_and_loads() {
    let text = "spawners:\n  - id: drive\n    on: other\n    life: 2bars\n    formation:\n      shapes: [trefoil, key]\n      hold: 1   # beats\n      faint: 0.6\n    make: emitter\n    template:\n      pos: [0, 0, 0]\n      rate: 0\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let f = scene.spawners[0].formation.as_mut().unwrap();
    assert_eq!(f.shapes, ["trefoil", "key"]);
    f.hold = 1.5;
    f.faint = 0.8;
    let dirty: Vec<EditOrigin> = ["spawners[0].formation.hold", "spawners[0].formation.faint"].map(edit).to_vec();
    let (out, skipped) = save_scene_text(text, &scene, &dirty, &[]).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(out.contains("hold: 1.5   # beats") && out.contains("shapes: [trefoil, key]"), "{out}");
    let (again, _) = parse_scene(&out, "scene.yaml").unwrap();
    let g = again.spawners[0].formation.as_ref().unwrap();
    assert_eq!((g.hold, g.faint, g.size), (1.5, 0.8, 0.5));
    assert_eq!((g.charge, g.leak, g.release, g.spread), (0.0, 0.1, 3.0, 0.0));
    // The build-up and direction keys: added on Save, read back.
    let mut scene = again;
    let f = scene.spawners[0].formation.as_mut().unwrap();
    (f.charge, f.leak, f.release, f.spread) = (1.0, 0.5, 35.0, 40.0);
    let keys = ["charge", "leak", "release", "spread"].map(|k| format!("spawners[0].formation.{k}"));
    let dirty: Vec<EditOrigin> = keys.iter().map(|k| edit(k.as_str())).collect();
    let (out2, skipped) = save_scene_text(&out, &scene, &dirty, &[]).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (again, _) = parse_scene(&out2, "scene.yaml").unwrap();
    let g = again.spawners[0].formation.as_ref().unwrap();
    assert_eq!((g.charge, g.leak, g.release, g.spread, g.hold), (1.0, 0.5, 35.0, 40.0, 1.5));
    // The shape list (groups allowed) and the look keys: added on Save, read back.
    assert_eq!((g.edge, g.fuzz), (1.0, 0.0));
    let mut scene = again;
    let f = scene.spawners[0].formation.as_mut().unwrap();
    (f.shapes, f.edge, f.fuzz) = (vec!["cosmos".into(), "whale".into()], 0.7, 0.4);
    let keys = ["shapes", "edge", "fuzz"].map(|k| format!("spawners[0].formation.{k}"));
    let dirty: Vec<EditOrigin> = keys.iter().map(|k| edit(k.as_str())).collect();
    let (out3, skipped) = save_scene_text(&out2, &scene, &dirty, &[]).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(out3.contains("shapes: [cosmos, whale]"), "{out3}");
    let (again, _) = parse_scene(&out3, "scene.yaml").unwrap();
    let g = again.spawners[0].formation.as_ref().unwrap();
    assert_eq!((g.shapes.clone(), g.edge, g.fuzz), (vec!["cosmos".to_string(), "whale".to_string()], 0.7, 0.4));
    let plain = "spawners:\n  - id: s\n    on: beat\n    life: 1bar\n    make: vortex\n    template:\n      pos: [0, 0, 0]\n      strength: 1\n";
    let (scene, _) = parse_scene(plain, "scene.yaml").unwrap();
    assert!(scene.spawners[0].formation.is_none());
    let (out, _) = save_scene_text(plain, &scene, &[], &[]).unwrap();
    assert_eq!(out, plain);
}

/// `lattice.thin_even` (Grid card) is off by default, is added on save and
/// loads back as set.
#[test]
fn thin_even_saves_and_loads() {
    let text = "lattice:\n  spacing: 0.2\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let l = scene.lattice.as_mut().unwrap();
    assert!(!l.thin_even);
    l.thin_even = true;
    let edits = [edit("lattice.thin_even")];
    let (out, skipped) = save_edits(text, &scene, edits.iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(out, "lattice:\n  spacing: 0.2\n  thin_even: true\n");
    let (back, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert!(back.lattice.unwrap().thin_even);
}

/// `lattice.core` (Grid card) is off by default, is added on save as one
/// map and loads back as set.
#[test]
fn core_saves_and_loads() {
    let text = "lattice:\n  spacing: 0.2\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let l = scene.lattice.as_mut().unwrap();
    assert_eq!(l.core_size, 0.0);
    l.core_size = 0.4;
    l.core_ring = 0.7;
    let edits = [edit("lattice.core")];
    let (out, skipped) = save_edits(text, &scene, edits.iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (back, _) = parse_scene(&out, "scene.yaml").unwrap();
    let b = back.lattice.unwrap();
    assert_eq!((b.core_size, b.core_ring), (0.4, 0.7), "{out}");
    // Changing it again rewrites the same map.
    let (mut scene2, _) = parse_scene(&out, "scene.yaml").unwrap();
    scene2.lattice.as_mut().unwrap().core_ring = 0.0;
    let (out2, _) = save_edits(&out, &scene2, edits.iter()).unwrap();
    let (back2, _) = parse_scene(&out2, "scene.yaml").unwrap();
    assert_eq!(back2.lattice.unwrap().core_ring, 0.0, "{out2}");
    assert!(!out2.contains("glow") && !out2.contains("fade_grid"), "{out2}");
}

/// `lattice.core.glow` and friends save into the same map and load back.
#[test]
fn core_glow_saves_and_loads() {
    let text = "lattice:\n  spacing: 0.2\n  core: { size: 0.4, ring: 0 }\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let l = scene.lattice.as_mut().unwrap();
    assert_eq!((l.core_glow, l.core_lopsided, l.core_width, l.core_fade_grid), (0.0, 0.6, 0.08, 0.0));
    l.core_glow = 0.8;
    l.core_lopsided = 0.5;
    l.core_width = 0.1;
    l.core_fade_grid = 0.3;
    let edits = [edit("lattice.core")];
    let (out, skipped) = save_edits(text, &scene, edits.iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let b = parse_scene(&out, "scene.yaml").unwrap().0.lattice.unwrap();
    assert_eq!((b.core_size, b.core_ring, b.core_glow, b.core_lopsided, b.core_width, b.core_fade_grid), (0.4, 0.0, 0.8, 0.5, 0.1, 0.3), "{out}");
}

/// A white hole's `deflect` and `deflect_radius` (emitter card) are added
/// on save and load back as set; default off.
#[test]
fn deflect_saves_and_loads() {
    let text = "emitters:\n  - id: hole\n    pos: [0, 0, 0]\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    assert_eq!(scene.emitters[0].deflect, Value::constant(0.0));
    scene.emitters[0].deflect = Value::constant(0.8);
    scene.emitters[0].deflect_radius = Value::constant(0.5);
    let (out, skipped) = save_edits(text, &scene, [edit("emitters[0].deflect"), edit("emitters[0].deflect_radius")].iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(out.contains("    deflect: 0.8\n") && out.contains("    deflect_radius: 0.5\n"), "{out}");
    let (back, _) = parse_scene(&out, "scene.yaml").unwrap();
    let src = |v: &Value| format!("{:?}", v.source);
    assert_eq!((src(&back.emitters[0].deflect), src(&back.emitters[0].deflect_radius)), (src(&Value::constant(0.8)), src(&Value::constant(0.5))));
}

/// A black hole's dying away (`fade_out`, `ringdown`, `ring_freq`) edited
/// on the spawner card is saved and Reset brings it back; a spawner without
/// them gets no lines.
#[test]
fn fade_out_saves_and_loads() {
    let text = "spawners:\n  - id: wells\n    on: bass\n    life: 2bars\n    make: sink\n    template:\n      pos: [0, 0, 0]\n      strength: 1\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let orig = scene.clone();
    let sp = &scene.spawners[0];
    assert_eq!((sp.fade_out, sp.ringdown, sp.ring_freq), (0.0, 0.0, 0.0));
    let (same, _) = save_scene_text(text, &scene, &[], &[]).unwrap();
    assert_eq!(same, text);
    assert!(!same.contains("fade_out"), "{same}");
    let sp = &mut scene.spawners[0];
    (sp.fade_out, sp.ringdown, sp.ring_freq) = (4.0, 0.5, 1.25);
    let edits = [edit("spawners[0].fade_out"), edit("spawners[0].ringdown"), edit("spawners[0].ring_freq")];
    let (out, skipped) = save_scene_text(text, &scene, &edits, &[]).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
    let sp = &back.spawners[0];
    assert_eq!((sp.fade_out, sp.ringdown, sp.ring_freq), (4.0, 0.5, 1.25), "{out}");
    crate::scene_file::reset::restore_scene(&mut back, &orig, "spawners[wells]").unwrap();
    assert_eq!(back.spawners, orig.spawners);
}

/// Black holes swallowing smaller ones (`swallow`) edited on the spawner
/// card is saved and Reset brings it back; a spawner without it gets no line.
#[test]
fn swallow_saves_and_loads() {
    let text = "spawners:\n  - id: wells\n    on: bass\n    life: 2bars\n    make: sink\n    template:\n      pos: [0, 0, 0]\n      strength: 1\n      merge: true\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let orig = scene.clone();
    assert_eq!(scene.spawners[0].swallow, 0.0);
    let (same, _) = save_scene_text(text, &scene, &[], &[]).unwrap();
    assert_eq!(same, text);
    scene.spawners[0].swallow = 1.5;
    let (out, skipped) = save_scene_text(text, &scene, &[edit("spawners[0].swallow")], &[]).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!(back.spawners[0].swallow, 1.5, "{out}");
    crate::scene_file::reset::restore_scene(&mut back, &orig, "spawners[wells]").unwrap();
    assert_eq!(back.spawners, orig.spawners);
}

/// White holes opened by a signal: `on: mix.band.high` (a dotted name is a
/// signal) saves, loads back as a signal, and Reset brings back the timer.
#[test]
fn spawner_on_signal_saves_and_loads() {
    let text = "spawners:\n  - id: white-holes\n    on: bar   # timer\n    cooldown: 3bars\n    max: 3\n    life: 64bars\n    store: 20\n    make: emitter\n    template:\n      pos: [0, 0, 0]\n      rate: 100\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let orig = scene.clone();
    assert_eq!(scene.spawners[0].on, SpawnOn::Bar);
    scene.spawners[0].on = crate::scene_file::on_from_word("mix.band.high");
    scene.spawners[0].threshold = 0.12;
    let (out, skipped) = save_scene_text(text, &scene, &[edit("spawners[0].on"), edit("spawners[0].threshold")], &[]).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(out.contains("on: mix.band.high   # timer"), "{out}");
    let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!((back.spawners[0].on.clone(), back.spawners[0].threshold), (SpawnOn::Signal("mix.band.high".into()), 0.12));
    assert_eq!(crate::scene_file::on_from_word("vocals"), SpawnOn::Voice("vocals".into()));
    crate::scene_file::reset::restore_scene(&mut back, &orig, "spawners[white-holes]").unwrap();
    assert_eq!(back.spawners, orig.spawners);
}

/// Galaxies: the spawner's `min_gap` and the fluid's swirl / spiral-arm
/// keys are saved, load back as set (default off), and Reset restores them.
#[test]
fn galaxy_keys_save_and_load() {
    let text = "fluid:\n  carry: 1\nspawners:\n  - id: wells\n    on: bass\n    life: 2bars\n    make: sink\n    template:\n      pos: [0, 0, 0]\n      strength: 1\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let orig = scene.clone();
    assert_eq!(scene.spawners[0].min_gap, 0.0);
    let f = scene.fluid.as_ref().unwrap();
    assert_eq!((f.keep_swirl.source.clone(), f.arms.source.clone(), f.arm_strength.source.clone()), (Source::Const(0.0), Source::Const(0.0), Source::Const(0.0)));
    let (same, _) = save_scene_text(text, &scene, &[], &[]).unwrap();
    assert_eq!(same, text);
    scene.spawners[0].min_gap = 1.6;
    let mut edits = vec![edit("spawners[0].min_gap")];
    let keys = [("keep_swirl", 0.7), ("swirl_size", 3.0), ("arms", 2.0), ("arm_strength", 0.12), ("arm_wind", 2.5), ("arm_speed", 1.5)];
    for (key, x) in keys {
        let path = format!("fluid.{key}");
        crate::scene_file::with_value(&mut scene, &path, |v| v.source = Source::Const(x)).unwrap();
        edits.push(edit(&path));
    }
    let (out, skipped) = save_scene_text(text, &scene, &edits, &[]).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!(back.spawners[0].min_gap, 1.6, "{out}");
    for (key, x) in keys {
        let got = crate::scene_file::with_value(&mut back, &format!("fluid.{key}"), |v| v.source.clone()).unwrap();
        assert_eq!(got, Source::Const(x), "{key}: {out}");
    }
    crate::scene_file::reset::restore_scene(&mut back, &orig, "spawners[wells]").unwrap();
    assert_eq!(back.spawners, orig.spawners);
    for key in crate::scene_file::reset::SHADE_KEYS {
        crate::scene_file::reset::restore_scene(&mut back, &orig, key).unwrap();
    }
    assert_eq!(back.fluid.unwrap().arms.source, Source::Const(0.0));
}

/// `fluid.settle` (dust from high or low sources glides onto the sheet):
/// default 0, saved, loads back, and Reset puts it back.
#[test]
fn fluid_settle_saves_and_loads() {
    let text = "fluid:\n  carry: 1\n  dent: 1\n";
    let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
    let orig = scene.clone();
    assert_eq!(scene.fluid.as_ref().unwrap().settle.source, Source::Const(0.0));
    crate::scene_file::with_value(&mut scene, "fluid.settle", |v| v.source = Source::Const(0.4)).unwrap();
    let (out, skipped) = save_scene_text(text, &scene, &[edit("fluid.settle")], &[]).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
    assert_eq!(back.fluid.as_ref().unwrap().settle.source, Source::Const(0.4), "{out}");
    crate::scene_file::reset::restore_scene(&mut back, &orig, "fluid.settle").unwrap();
    assert_eq!(back.fluid.unwrap().settle.source, Source::Const(0.0));
}
