# musixvid scene format — v1 (draft)

A scene describes **what is in the space and how the music moves it**. It is a YAML file,
hot-reloaded while the track plays. The rule of the format: **every number can be a constant
or a binding**. Positions, forces, rates, colours and post effects are all bound the same way.

A scene is effectively a serialised node graph (sources → operators → parameters). The
future node editor reads and writes this same file.

```
scenes/<name>/scene.yaml
```

The engine picks a scene with `--scene <dir|file>`. A track can name its default scene later.

## Space

- **3D** scene space, origin at the centre, **y up, z towards the viewer** (right-handed).
- Particles simulate in 3D. A 2D scene is simply one where everything sits at z = 0 and the
  camera is orthographic: omitted `z` values default to 0.
- With the default camera, the short side of the output spans -1..1 at z = 0; the long side
  extends past ±1 (±1.78 at 16:9).
- Angles are degrees. In the z = 0 plane, 0 = right, counter-clockwise.
- **Orientation**: the rule "short side spans -1..1" holds in landscape (16:9) and portrait (9:16,
  for vertical video apps) alike. A portrait output shows x in -1..1 and y in about -1.78..1.78,
  so scenes keep their scale and gain room above and below. Scenes can adapt with the `orientation`
  and `aspect` sources.

## Camera

```yaml
camera:
  projection: perspective        # or orthographic (flat 2D look)
  pos: { around: [0, 0, 0], radius: 3.0, angle: { lfo: saw, period: 16bars, range: [0, 360] }, elevation: 15 }
  target: core                   # a point or an entity id
  fov: { from: energy, range: [45, 60] }   # degrees across the output's SHORT side, perspective only
  roll: 0
  up: [0, 1, 0]                  # which world direction is up on screen: [0, 1, 0] (default, flat
                                 # scenes) or [0, 0, 1] for landscapes whose height is z (keeps the
                                 # horizon level while the camera steers). Camera card: "Up is".
depth:                           # depth cues ("fake 3D" works with both projections)
  fog: { density: 0.25, color: "#000000" }   # color may be a mix, like render.background (see Look)
  size_attenuation: true         # far particles are smaller
  # later, with a discrete GPU: depth_of_field: { focus: core, aperture: … }
```

Additive particle blending is order-independent, so 3D particles need no depth sorting.

With [`lattice.terrain`](#terrain-mountains-and-a-winding-valley-latticeterrain) the camera also
follows the winding valley (slides onto its floor and steers into the bends, `terrain.steer`).

### Following the action (`camera.follow`)

```yaml
camera:
  follow:
    amount: 0.7        # 0 = ignore the action, 1 = centre on it fully
    zoom: [0.55, 1.0]  # distance multiplier: [closest, home]; 1.0 = the scene's own framing
    smooth: 1.5        # seconds; slow, cinematic moves
```

The authored `pos`/`target`/`fov` are the "home" shot; `follow` adjusts it afterwards. It moves
the target towards the [`focus.*`](#sources) centre by `amount`, and scales the camera distance
(perspective; the viewing direction is kept) or the view size (orthographic) between `zoom[0]`
and `zoom[1]`: close in when `focus.activity` is high and `focus.spread` is small, back to
`zoom[1]` when calm or spread out. The focus region (centre ± spread, plus a 25% margin) is always
kept in frame, but the zoom never goes further out than `zoom[1]`. All three fields are values
(bindable); defaults 0.7, [0.6, 1.0], 1.5. Without `follow`, the camera is exactly as authored.

### Camera moves

`camera.moves` turns the authored camera with the music: it **visits the side the stereo leans,
then comes home** to the middle. Applied on top of the authored shot, before `follow` and the
manual fly camera. Every key is optional (defaults shown):

```yaml
camera:
  moves:
    steer_by: stereo        # stereo (mix pan) | <voice> stereo | none
    views: [top_down, banked]   # any of top_down, edge_on (home); banked, straight (sides)
    sensitivity: 0.008      # how small a lean counts
    compare_over: 4         # seconds of recent average to compare against
    every: 1bar             # changes start at most this often, on the grid
    turn_time: 2.5          # seconds to swing round (~2/3 of the way; settled by ~3x)
    tilt: 35                # banked: degrees away from the home view
    swing: 25               # banked: degrees sideways
    roll: 70                # banked: degrees of bank, so the stream enters from that side
    shift: 0.9              # banked: sideways look offset
    flat: 0.6               # share of the time at home (0..0.95)
    across: 90              # landscape only: turn the picture sideways, flipping way on each homecoming (0 = off)
    calm_with: energy       # energy | none: calm passages bank less
    calmness: 0.8           # 0 = ignore the feel, 1 = calm passages hardly move
    spin:                   # optional: full 360° turns on big moments
      on: [sections, drums] # section changes and/or a voice's strong hits (default: sections only)
      threshold: 0.8        # how strong a hit
      cooldown: 4bars       # at most one spin per this long
      time: 2bars           # one turn takes this long
      orbit: false          # also circle round, not just roll
```

- **Lean**: the pan smoothed over 0.5 s minus the pan smoothed over `compare_over` s, so an
  off-centre or near-mono mix still leans both ways. Past ±`sensitivity` it is left/right.
- **Views**: home views are `top_down` (the authored shot) and `edge_on` (level with the grid,
  so it collapses to one flat line); they alternate when both are on. Side views are `banked`
  (tilt, swing, roll, scaled by the feel) and `straight` (a full 90° roll, level: the stream runs
  straight along the screen). With both side views on, each visit picks one by a fixed coin flip
  per bar; intense passages favour `straight`.
- **Timing**: decisions only on `every` lines. Every visit returns home (always via the middle)
  when the lean fades, flips, or after a couple of slots, then stays home long enough to make
  `flat` of the time. Glides are computed from the time of the last change.
- **Both edges**: a side that already had well over half of the away time is visited mirrored,
  so the stream enters from the left and right about equally on any mix.
- **Feel**: overall stem energy (or `mix.rms` without stems) smoothed over 3 s; banking is
  scaled by `1 - calmness + calmness * feel`.
- **Spin**: start times are fixed by the analysis (section starts, hits ≥ `threshold`, thinned
  by `cooldown`). The roll only accumulates (0 → 360 → 720), towards the leaning side, or the
  other way from last time when there is no clear side.
- `tilt`, `swing`, `roll` and `shift` are values (bindable); the rest are plain settings.
- Sources: `moves.lane` (−1 left .. 1 right) and `moves.side` (0 home .. 1 fully to a side) let
  other things follow the camera's mood, e.g. `follow: { amount: { from: moves.side, scale: 0.35 } }`.

The 🎥 Camera button in the card toolbar edits all of this with plain controls.

### Camera controls (live, while the visualiser runs)

The scene's camera is only the starting point: you can fly it yourself, like a VJ.

| Input | Does |
|---|---|
| mouse wheel, `+` / `-` | zoom towards the point under the cursor (perspective: moves in; orthographic: shrinks the view box) |
| right-drag, arrow keys | pan |
| middle-drag, Shift + right-drag | orbit around the current target |
| `Home`, double-click on empty space | give the camera back to the scene (eases back over ~1 s) |
| timeline strip (bottom of the window) | click or drag to jump in the track; Play/Pause plays/pauses; shows song sections (repeated labels share a tint), faint bar ticks, a loudness line and faint event marks (amber = drive releases, blue = wells; the Marks button hides them). Hidden with the rest of the UI by TAB; never in --snapshot/--video |

While you steer, your camera wins and `camera.follow` has no effect; a small "manual camera"
hint shows in the bottom-right corner (hidden with the rest of the UI by TAB). Left click stays
for picking things (cards), and wheel/drags over a card or the toolbar do not move the camera.

## Values (bindings)

A value is one of:

```yaml
size: 0.4                                   # constant
size: bass.rms                              # a signal by name, raw
size: { from: bass.rms, smooth: 0.15, range: [0.2, 0.9] }   # source + operators
```

In the map form, `from` (or another source key, see below) comes first; **operators then apply
in the order written**.

**On the cards (click-the-picture UI)** every slider has a small ♪ toggle ("follow the music").
Off, the field is a plain number. On, it shows *follows [sound]*, *how much* and *smooth*, and
writes a binding around the slider's number (moving the slider moves that centre):

```yaml
strength: { from: bass.rms, smooth: 0.15, range: [1.5, 3.5] }          # loudness / brightness: rests at 1.5, rises
pos: [{ from: mix.pan, smooth: 0.3, scale: 0.5, offset: 0 }, 0, 0]     # stereo pan / focus.*: swings both ways
rate: { from: beat.phase, invert: true, range: [60, 300] }             # a pulse on every beat
```

*How much* = 1 swings the value by half the slider's width. The menu lists each voice's
loudness (`.rms`), stereo (`.pan`) and brightness (`.centroid`) where the bundle has them, plus
Beat and Bar. Saving writes the binding in flow style on the field's one line (comments kept);
a field the file left out is added as a new line in its block. A binding the cards didn't
make shows as "custom" and is edited in the Advanced inspector.

**Reset** (back to how this scene came). Every card has a **Reset** button next to *Close*, and
the toolbar has **Reset all**. A reset is like any card change: you see it at once, and **Save**
writes it (the restored part is put back exactly as the original wrote it, comments included).
Particles, held matter and live wells keep going; only settings go back.

| card | its Reset puts back |
|---|---|
| Scene | `render`, `post`, `palette`, and the grid brightness (`lattice.intensity`) |
| Camera | `camera` (position, aim, lens, up, camera moves) |
| Grid | `lattice` (all of it, the Land's mountains included) |
| Land | `lattice.terrain` |
| a well / emitter / swirl / spawner | that one thing (by id); one added later has no original |
| Reset all | the whole file |

"How this scene came" is `scene.original.yaml` next to `scene.yaml`: the first Save from the
cards copies `scene.yaml` there before writing, and nothing ever writes it again (until then,
`scene.yaml` itself is the original). It is never loaded as a scene, and git ignores it. To make
your current look the new starting point, delete `scene.original.yaml`. (The mapping lives in
`engine/src/cards/reset.rs`.)

### Sources

| source | meaning |
|---|---|
| `from: <signal>` | any signal in the analysis bundle (`drums.rms`, `midi.ch2.gate`, `mix.centroid`, …) or a scene signal (below) |
| `hits: <voice>` | 0 except on frames where the voice has events; then the event strength (sum if several). Pair with `envelope`. |
| `pitch: <voice>` | pitch of the voice's latest event, as pitch class 0..1 (C=0); holds between events |
| `note: <voice>` | pitch of the voice's latest event as a continuous MIDI note number (A4 = 69, middle C = 60), so octaves count; holds between events, unpitched events keep the previous note, 60 before the first. Pair with `notes`. |
| `lfo: sine\|tri\|saw\|square\|noise` + `period:` + optional `phase:` | oscillator 0..1. `period` is seconds (`2`, `2s`) or musical (`1beat`, `2beats`, `1bar`, `4bars`), locked to the beat grid |
| `time` / `beat.phase` / `bar.phase` | seconds; 0..1 within the current beat / bar |
| `section.progress` / `section.index` | 0..1 through the current section; section number |
| `section.last` | 1 from the start of the track's last section on (also after it ends), else 0; always 0 if the bundle has no sections. E.g. `{ mul: [section.last, section.progress] }` is 0 until the last section, then 0..1 through it |
| `song.progress` | 0..1 through the whole track (its length from the bundle); 0 if the length is unknown. E.g. `{ from: song.progress, range: [-5.667, 1], clamp: [0, 1] }` is 0 until 85 % and then rises to 1 at the end. Both depend only on the playhead, so seeking and `--deterministic` give the same values |
| `section` | the current section label, only useful with `map` |
| `orientation` | `portrait` or `landscape` (square counts as landscape), only useful with `map` |
| `aspect` | output width / height (1.78 for 16:9, 0.5625 for 9:16) |
| `age` / `age_s` / `arrival` / `to_event` / `strength` / `seed` / `seed2` / `store` | per-instance values, **only inside `spawners[].template`** (see [Spawners](#spawners)); elsewhere they are an error |
| `from: focus.x` / `focus.y` / `focus.z` | where the action is: the weighted average of all entity positions, fixed and spawned. Weights: sinks and vortices by \|strength\|, emitters by rate / 500 plus recent bursts (count / 100, fading with a 0.6 s half-life), bodies by intensity; the origin always counts a little (0.05), so an empty scene focuses on 0,0,0 |
| `from: focus.spread` | weighted radius (scene units) of the action around that centre |
| `from: focus.activity` | 0..1, how much is happening overall: total weight over its recent peak (the peak relaxes over ~20 s), smoothed over 0.4 s |
| `from: moves.lane` / `moves.side` | the camera moves (see [Camera moves](#camera-moves)): −1 left .. 1 right; 0 home .. 1 fully to a side |
| `accumulate: <value>` + optional `decay:` | running total of another value over the song: adds the value **per second** (a bare `hits: <voice>` instead adds each hit's strength once), so things can grow and stay grown. `decay` (per second, default 0) lets the total leak away, so it settles where input and leak balance (input / decay). See below |
| `sum: [v, …]` / `mul: [v, …]` / `max: [v, …]` / `min: [v, …]` | combine values (each element is itself a value) |
| `steps: [v, …]` + `on:` + optional `threshold:` / `every:` / `glide:` | step through a list of values in time with the music (see below). `on` is a voice (its events, ignoring those weaker than `threshold`, default 0), `beat`, `bar` or `section` (section changes). Moves on every `every`-th event (default 1); `glide` eases between steps over that many seconds (default 0 = jump) |

**Steps.** The value is `steps[k % len]`, where k is how many qualifying events have
happened so far (divided by `every`). Each step may itself be a value. Event times are
worked out once when the scene loads, so k depends only on the playhead: seeking and
replaying always give the same value, glide included (it eases with a smoothstep,
timed from the event that made the step). Operators after it apply as usual.
Errors: an empty list, a missing `on`, or an unknown voice. Cards offer it as **Steps**
in a slider's ♪ menu (positions with + / − / ↑ / ↓, "move on", "only hits stronger
than", "every N" and "glide").

```yaml
# A strip that moves left → middle → right → middle, one position per
# second strong bass hit, easing over 0.3 s.
lane: { steps: [-0.8, 0, 0.8, 0], on: bass, threshold: 0.6, every: 2, glide: 0.3 }
```

**Accumulate.** The total is worked out **once when the scene loads** (and again when its
input is edited), by replaying the input from the start of the song on a fixed 1/60 s step.
So the value depends only on the playhead: seeking backwards or forwards, `--deterministic`
and replaying all give exactly the same value (a live running sum would be wrong after a
seek). The price: the input may only use what the analysis knows ahead of time (analysis
signals, `hits`, `lfo`, `time`/beat/bar/section sources, `steps`, and any operators); scene
signals, `focus.*`, per-instance sources, `mass`, `pitch`/`note`, `velocity` and another
`accumulate` inside it are errors. There is no `max` key: cap it with the usual operators after
it (`clamp: [0, 1]`, `range`, `scale`); without `decay`, a capped total simply stays full.
**Inside a spawner template** each instance counts from its own spawn (it starts at 0 when
born), exact also with `decay`.

```yaml
# Grows a little with every loud stretch, never shrinks, full at 1.
height: { accumulate: { from: mix.rms, curve: 2 }, scale: 0.02, clamp: [0, 1] }
# Each drum hit adds its strength; the pile slowly melts (about 10 % per second).
heap:   { accumulate: { hits: drums }, decay: 0.1, scale: 0.05 }
```

The `focus.*` sources are measured after the entities each frame, so they **lag one frame**
(that way an entity can bind to `focus.x` without depending on itself).

### Operators

| operator | effect |
|---|---|
| `envelope: [attack_s, release_s]` | follow with separate rise and fall times (turns `hits` into shapes) |
| `smooth: s` | one-pole smoothing with time constant `s` seconds |
| `curve: k` | `x^k` for x ≥ 0 (k > 1 punchier, k < 1 softer) |
| `range: [lo, hi]` | map 0..1 → lo..hi (clamps first) |
| `notes: [lo, hi]` | map MIDI notes lo..hi → 0..1 (clamped), e.g. `{ note: midi.ch1, notes: [36, 84], range: [-1.6, 1.6] }` |
| `scale: k` / `offset: k` | multiply / add (k may itself be a value) |
| `clamp: [lo, hi]` | clamp |
| `map: { A: 0.3, B: 1.0, default: 0.5 }` | look up by label (with `section` or `orientation` as the source) or nearest key otherwise |
| `quantize: 1beat` | sample and hold, updating only on the beat / bar |
| `invert` | `1 - x` |
| `below: k` / `above: k` | 1 if x < k (x > k) else 0, e.g. for `release.when` |

### Scene signals

Named intermediate values, usable anywhere as `from: <name>`. Evaluated in dependency order;
cycles are an error.

```yaml
signals:
  energy: { sum: [midi.ch0.gate, midi.ch1.gate, midi.ch2.gate, midi.ch3.gate], curve: 1.5 }
  kick:   { hits: drums, envelope: [0.005, 0.25] }
```

## Positions

Every entity (and the camera) has `pos`, in one of three forms. Each part is a value; `z` may be omitted (0).

```yaml
pos: [0.0, -0.6]                                     # cartesian, z = 0
pos: [0.0, -0.6, { from: bass.rms, range: [0, -2] }] # cartesian 3D
pos: { x: { from: bass.pan, range: [-0.8, 0.8] }, y: -0.5, z: 0.3 }
pos: { around: core, radius: 0.6, angle: { lfo: saw, period: 8bars, range: [0, 360] } }   # orbit in the z = 0 plane
pos: { around: core, radius: 0.6, angle: 90, elevation: 30 }                             # spherical: elevation above that plane
```

`around` is a point `[x, y]`, `[x, y, z]` or another entity's id: it follows that entity as it moves.
An optional `axis: [x, y, z]` tilts the orbit plane (default `[0, 0, 1]`).

**On the land** (with [`lattice.terrain`](#terrain-mountains-and-a-winding-valley-latticeterrain)):
in the map form, write `valley:` instead of `x:` to measure x from the valley's centre line (at
this y), and/or `ground:` instead of `z:` for the height above the ground there. Both are
worked out every frame, so something gliding along y stays in the valley and on the slope.
Without terrain they act like plain `x` / `z`.

```yaml
pos: { valley: 0, y: 3, ground: 0.02 }                  # on the valley floor, 3 ahead
pos: { valley: -1.2, y: { from: age, range: [4, -2] }, ground: 0 }   # a tree on the left slope, gliding past
pos: { x: 0.5, y: 6, ground: 0.3 }                      # fixed x, 0.3 above the land there
```

## Entities

Up to 32 emitters, 8 sinks and 8 vortices in v1. Every field shown is optional except `id`.

```yaml
emitters:
  - id: fire
    pos: { around: core, radius: 0.62, angle: 90 }
    rate: 0                               # continuous particles/second
    bursts: { on: midi.ch2, count: { from: velocity, range: [200, 3000] } }  # per event; `velocity` = that event's strength
    direction: { towards: core }          # or an angle value; `spread` in degrees
    spread: 40
    speed: [0.2, 0.6]                     # min, max (each a value)
    life: [1.5, 4.0]
    size: 1.0
    color: { hue: { pitch: midi.ch2, range: [0.0, 0.08] }, sat: 0.9, value: 1.0, intensity: 2.0 }
    shape: chevron                        # particle look (fixed): dot (default), chevron, square, triangle, ring, streak, drop
    weight: 1.0                           # mass each particle adds to a sink holding it (default 1; read at spawn, 0..255)
    pull: 0.8                             # also pulls like a well of this strength (default 0 = none; negative pushes)
    pull_radius: 0.4                      # how far that pull reaches (default 0.4)
    bump: 0.0                             # a gentle round hill in the grid under it, this high (default 0 = none; at most 4 drawn; for white holes)
    spike: 0.0                            # white hole: the grid rises into a sharp upward spike under it, this high (the mirror of a well's dent:
                                          # height (1 - r/base)^3, base = 0.35 + 0.6 x height; default 0 = none; at most 4 with `push`).
                                          # Matter lying in the dents (`fluid.dent`) rides up it and slides down its slopes, outward
    push: 0.0                             # white hole: how hard it pushes the grid lines outward, 0..1 (the reverse of `inflow`'s squeeze:
                                          # cells near the tip up to 2.3x wider, eased off to nothing at 1.3 x the spike's base; never folds).
                                          # Emitters with `bump`, `spike` or `push` are left out of `focus.*` (the camera follows the wells)
    deflect: 0.0                          # white hole: steers passing matter round it like water round a post (default 0 = none; Emitter
                                          # card "How strongly white holes deflect passing matter", 0..2). The part of a particle's motion
                                          # heading into the hole turns sideways, same speed (share = deflect x exp(-(r/deflect_radius)^2),
                                          # capped at 1), and the fluid's flow turns the same way; outward motion (its own spray) is untouched.
                                          # Not a push: nothing is flung away. Only in x-y (the grid plane); the grid itself is not changed. At most 4.
    deflect_radius: 0.3                   # how far the deflection reaches ("How far the deflection reaches"; gone by about 2x this)
    grounded: false                       # true: wells, swirls and the wind leave its particles alone, only
                                          # `fields` gravity + drag move them (things painted on the land:
                                          # rivers, moss). Card: "Stays on the land".

sinks:
  - id: core
    pos: [0, 0]
    strength: { from: energy, range: [0.25, 1.6] }   # negative repels
    radius: 0.5                                       # falloff distance
    absorb: true                                      # particles reaching it are held inside
    hold: 8                                           # seconds a held particle stays at most (default 8), so mass can't grow forever
    release: { when: { from: energy, below: 0.01 }, force: { from: energy, smooth: 2.0, range: [1, 6] } }
    attract: 0.01                                     # drift towards other wells (default 0 = off)
    merge: true                                       # rims never overlap (default false)
    disc: { radius: 1.6, spin: 0.5, anti: 0.05 }      # held particles orbit in a disc (default: no disc)

vortices:
  - id: swirl
    pos: { x: { from: mix.centroid, range: [-1, 1] }, y: 0.3 }
    strength: { from: other.rms, range: [-1, 1] }    # sign sets direction
    radius: 0.4
    axis: [0, 0, 1]                                  # spin axis; default spins in the z = 0 plane
```

### Mass (`weight`, `mass`, `absorb_scale`, `hold`)

A sink with `absorb: true` has a **mass**: the summed `weight` of the particles it holds right
now. It is counted on the GPU and arrives a frame or two late. Mass is normalised by the
top-level `absorb_scale` (default 2000: that much held weight reads as 1.0). Held particles
leave after `hold` seconds, on `release`, or when their (spawned) sink dies.

- `{ from: mass }` - a fixed sink's own mass (in any of its values), or, inside
  `spawners[].template`, that instance's mass (it follows the instance, not a GPU slot).
- `{ mass: core }` - the mass of the fixed sink `core`, usable anywhere.

```yaml
absorb_scale: 1000                     # 1000 held weight = mass 1.0
emitters:
  - { id: dust, pos: [0, -0.8], rate: 300, weight: 0.5 }
sinks:
  - id: core
    absorb: true
    hold: 6
    strength: { sum: [0.5, { from: mass, clamp: [0, 1], range: [0, 1.5] }] }   # pulls harder as it fills
    body: { size: { mass: core, clamp: [0, 1], range: [0.05, 0.2] } }
```

### Wells acting on each other (`attract`, `merge`, `disc`)

All three are opt-in per sink and also work in `spawners[].template`.

- **`attract`** (a value, default 0): how fast this well drifts towards the other wells. The
  pull from each other well is its `strength` (negative pushes) over the squared distance,
  softened within 0.1 units, times `attract`; drift speed is capped at 2 units/s. Typical
  values are 0.005-0.05. The drift is an **offset added on top of `pos`**, kept by the engine,
  so authored motion (e.g. spawned wells gliding down their lanes) still works. It starts
  from zero when a spawned well appears and after a backwards seek.
- **`merge: true`**: event horizons never overlap. The horizon is the visible rim, i.e. the
  `body` size (a sink without a body has no horizon and never merges, unless its spawner
  has `swallow`: then its dark core is the horizon, see "Black holes swallowing smaller ones"). When two rims touch
  and either well has `merge`:
  - a **spawned** well is swallowed: the bigger rim (then the larger mass) survives and takes
    the smaller one's held particles and mass (summed); the swallowed instance ends early. An
    authored well always survives against a spawned one.
  - two **authored** wells are pushed apart until their rims just touch (authored things are
    never deleted).
  The surviving well's mass shows the sum at once; the GPU count confirms it a frame or two later.
- **`disc: { radius, spin, anti }`** (plain numbers): with `absorb: true`, swallowed particles
  orbit in a flat spinning disc just outside the rim, in the well's z = 0 plane, keeping their
  colour and shape, instead of sitting in the centre. `radius` is a multiple of the rim
  (default 1.6; without a body, of the capture zone 0.15 x `radius`), `spin` is turns per
  second (default 0.5). Both grow with the well's mass (mass 1: disc 25 % wider, spinning
  twice as fast); inner matter goes round faster. Particles are caught at the disc's outer
  edge (1.2 x disc radius) rather than near the centre. `anti` (0..1, default 0) is the share
  of caught particles that become antiparticles: inverted hue, spinning the other way. On
  `release` disc particles spiral outward with their orbital speed; on a merge they glide
  over to the survivor's disc. They still leave after `hold` seconds.

### Galaxies round black holes (`fluid.keep_swirl`, `fluid.arms`)

Stylised, no N-body physics; all keys sit in the `fluid:` block, default off (0), and act on
the free particles round every well with a positive `strength` (an `absorb` disc is separate,
see `disc` above):

```yaml
fluid:
  keep_swirl: 0.7     # "How much matter keeps swirling round a black hole" (0..1)
  swirl_size: 2.5     # "How wide a black hole's swirling disc is": radius = this x well radius x sqrt(strength)
  arms: 2             # "How many spiral arms" (0 = off, rounded, up to 8)
  arm_strength: 0.12  # "How strong the spiral arms are" (units per second of herding)
  arm_wind: 2.5       # "How tightly the arms wind" (0 = straight spokes)
  arm_speed: 1.5      # "How fast the arms turn (turns per minute)"
```

- **`keep_swirl`**: inside the disc (a soft circle of radius `swirl_size` x radius x
  sqrt(strength), so strong wells get big discs and weak ones almost none) particles lose
  this share of their inward motion, measured from the moving well, and keep their sideways
  speed: matter circles in a flat disc and spirals in slowly instead of falling straight in.
- **`arms`**: a log-spiral pattern, `cos(arms x (angle - pattern) + arm_wind x ln(r / disc))`,
  turning at `arm_speed` (keep it a plain number: the pattern angle is speed x time, so
  seeking stays exact). Matter in the disc is nudged towards the nearest crest at up to
  `arm_strength` units per second (scaled by the well's strength, capped at 1.5, and faded
  out at the very centre), so it bunches into trailing arms (for wells that spin
  counter-clockwise, i.e. positive `fluid.spin`). Small values (0.05-0.2) keep it calm.

### Room between holes (`spawners[].min_gap`)

`min_gap` (scene units, default 0 = off) on a spawner: a new instance is not made when it
would appear closer than this to a live instance of any spawner that also has a `min_gap`
(e.g. black-hole wells and white holes keep apart; card: "How much room holes keep between
them"). The distance is from where the new one appears (its template `pos` plus `wander`) to
where the others are now (plus their drift). A skipped trigger does not start the
`cooldown`. The timeline's birth marks ignore the gap.

Emitter `direction` accepts `{ towards: <entity|point> }`, an angle (in the z = 0 plane), or a vector `[x, y, z]`.

Emitter `shape` sets what every particle of that emitter looks like. All shapes glow and bloom like the default dot.

| shape | look | turns to face its motion |
|-------|------|--------------------------|
| `dot` | soft glowing point (default; fast ones stretch a little along their motion) | stretches |
| `chevron` | arrowhead `>` | yes |
| `square` | small square | no |
| `triangle` | triangle, a corner leading | yes |
| `ring` | hollow circle | no |
| `streak` | thin line along the velocity, brightest at the head; always at least 4x longer than wide | yes |
| `drop` | raindrop, point leading | yes |

Shapes fill less of a particle than a dot does, so they usually want a larger `size` (about 1.5–2.5). Example:
`- { id: embers, pos: [0, -0.8], rate: 200, direction: 90, spread: 30, size: 1.8, shape: chevron }`.

Any emitter, sink or vortex can also have a visible `body:` (see [Bodies](#bodies)).

## Spawners

Entities above exist all the time. A spawner instead creates short-lived
**instances** of an entity whenever a musical event happens, so things can
appear with the music rather than on a loop.

```yaml
spawners:
  - id: bass-wells
    on: bass            # a voice's events (like `hits:`), or `beat`, `bar`, `section`, or a signal (below)
    threshold: 0.3      # ignore events weaker than this (strength 0..1; default 0)
    cooldown: 1beat     # min time between spawns (period syntax; default none)
    max: 4              # most alive at once (1..32, default 4)
    when_full: skip     # skip (default) the new event, or `replace` the oldest instance
    life: 8bars         # how long each instance lives, from its creation (period syntax; required)
    lead: 0             # create each instance this long BEFORE its event (period syntax; default 0)
    make: sink          # sink | emitter | vortex
    template:           # the normal entity fields, without `id`
      pos: [{ from: seed, range: [-0.7, 0.7] }, { from: age, range: [2.9, -0.94] }, 0]
      strength: { from: strength, scale: { from: age, invert: true }, range: [0, 2.5] }
      radius: 0.45
      body: { shape: blob, size: { from: strength, range: [0.05, 0.16] } }
```

Inside a template, besides every normal source and operator:

| source | meaning |
|---|---|
| `age` | 0 → 1 over the instance's life (musical lives follow the beat grid) |
| `age_s` | seconds since the instance was spawned |
| `arrival` | 0 when the instance is created → 1 exactly on its event, then keeps rising past 1 at the same pace until it dies (2 = one more `lead` after the event). Always 1 without a `lead` |
| `to_event` | seconds until the event: positive before it, 0 on it, negative after |
| `strength` | strength of the event that spawned it, frozen at spawn (`beat`/`bar`/`section` events have strength 1) |
| `seed`, `seed2` | two independent random numbers 0..1, fixed per instance |
| `mass` | a spawned sink's held weight / `absorb_scale` (see [Mass](#mass-weight-mass-absorb_scale-hold)) |
| `store` | share of the spawner's `store` still held, 1 full .. 0 empty (1 without a store; see [White holes](#white-holes-store-drain-wander-reach)) |

### Arriving on the hit (`lead`)

The analysis is done before playback, so every event is known in advance. With
`lead`, each instance is created that long **before** its event and can travel
in to land exactly on the hit, like notes on a rhythm-game highway.

- `strength` is still that event's strength.
- `threshold`, `cooldown`, `max`/`when_full` decide per event as usual
  (cooldown is measured between event times; `max` counts the instances alive
  when the new one is created).
- `life` counts from creation, so it must cover the lead: `lead` longer than
  `life` is an error (mixed units are compared at the song's tempo).
- Seeking anywhere, even into the middle of a lead, shows exactly the
  instances that would be there when playing (including ones whose event is
  still up to `lead` ahead).

Worked example: a well that appears 7 bars early high above the scene, sinks
down and reaches `y = -0.35` exactly on the bass note, then stays there:

```yaml
spawners:
  - id: falling-wells
    on: bass
    threshold: 0.5
    cooldown: 2bars
    max: 4
    lead: 7bars         # created 7 bars before the bass note...
    life: 9bars         # ...and lives 2 bars after it (life >= lead)
    make: sink
    template:
      # arrival 0 -> 1 over the 7 bars; `range` clamps, so after the hit
      # (arrival > 1) it stays at -0.35.
      pos: [{ from: seed, range: [-0.6, 0.6] }, { from: arrival, range: [1.4, -0.35] }, 0]
      # gentle while travelling, full pull from the hit on
      strength: { from: arrival, curve: 3, range: [0.2, 2.0] }
      radius: 0.4
```

These names shadow an analysis signal of the same name inside templates, and
are an error anywhere else.

Behaviour:
- Instances are added after the fixed entities of their kind, within the GPU
  limits (8 sinks, 32 emitters, 8 vortices, 48 bodies). Extras are dropped
  silently for that frame and counted in the overlay's scene warnings.
- Spawned sinks bend the lattice like fixed ones. `release:` is not supported
  on spawned sinks yet (an error); `absorb` works.
- Instances follow the playback clock: seeding uses the spawner id and the
  event's index, and seeking backwards replays the events from the start, so
  the same moment always shows the same instances. (Smoothing/envelope state
  inside a template restarts after a seek.)
- Each instance has its own operator state (smoothers, envelopes).
- A template may orbit `around` a fixed entity; fixed entities cannot refer to
  instances.
- The inspector does not show or save spawners yet; edit them in the YAML.

### White holes (`store`, `drain`, `wander`, `reach`)

The time-reverse of a well: a spawner whose instances hold a **store** of matter,
empty it, then close. All four keys are optional and off by default (0), and work
with any `make`, though they are meant for emitters. "+ Add > White hole" makes one.

```yaml
  - id: white-holes
    on: other
    cooldown: 4bars
    max: 3
    life: 64bars                 # a cap only: the store runs out first
    store: 14                    # how much it holds: seconds of emptying at drain 1 (0 = off)
    drain: { sum: [0.3, { from: mix.rms, scale: 2.5 }] }   # how fast it empties, per second (default 1)
    wander: 0.1                  # how fast it wanders (scene units per second; 0 = stays put)
    reach: 1.3                   # how far it strays from its `pos` (scene units)
    make: emitter
    template:
      pos: [{ from: seed, range: [-3.8, 3.8] }, { from: seed2, range: [-1.2, 4.6] }, { from: store, curve: 0.7, range: [0, 0.7] }]   # z: spray from the spike's tip
      rate: { mul: [{ from: store, curve: 0.5 }, { from: level, range: [6000, 20000] }] }
      spike: { from: store, curve: 0.7, range: [0, 0.7] }
      push: { from: store, curve: 0.7, range: [0, 0.9] }
```

- `from: store` (template only): the share still held, 1 full .. 0 empty (always 1
  without a `store`). Tie the rate, `spike` and `push` to it so the hole
  sinks back and stops pushing as it empties, with no pop.
- The instance retires once the store is empty (or at the end of `life`, whichever
  comes first), which frees its place under `max`.
- `drain` follows the same rules as `accumulate` (worked out once from the
  analysis, so seeking gives the same result): only analysis-known inputs
  (`mix.rms`, `hits`, `lfo`, ...), not scene `signals`.
- `wander`/`reach`: each instance follows its own smooth, never-repeating path
  (three slow sines per axis from its seed), starting at its `pos`. Also works on
  spawned wells and swirls.
- On the spawner card: "How much matter it holds", "How fast it wanders",
  "How far it wanders"; the emitter's hill is "Hill in the grid under it".

### Spawning from a signal (`on: mix.band.high`)

`on:` may also name an analysis signal (any dotted name, e.g. `mix.band.high`,
`vocals.rms`). The signal is averaged over the last 2 s and checked every 0.1 s;
while that average is at or above `threshold`, the spawner may fire (strength 1),
paced by `cooldown` and `max` as usual. So it follows passages, not single hits:
nothing opens while the signal stays low. Computed from the analysis up front, so
seeks, `--snapshot` and `--video` agree. Spawners only (not `steps`).

```yaml
  - id: white-holes
    on: mix.band.high   # the bright high end of the mix
    threshold: 0.12     # signals are normalised per track: most music sits low
    cooldown: 3bars
    max: 3
```

On a white-hole spawner (one with a `store`) the card's picker reads "What music
opens a white hole": the high end of the mix, a voice (vocals, drums, other...),
or "Bar (a timer)". `MUSIXVID_LOG_BIRTHS=1` prints every spawner's spawn times at load.

### Black holes swallowing smaller ones (`swallow`)

Spawned wells with `merge: true` normally merge only where their `body` rims
touch, and vanish at once. With `swallow` (seconds, default 0 = off) on the
spawner, black holes swallow smaller ones they touch, smoothly:

```yaml
spawners:
  - id: wells
    swallow: 1.5     # seconds a swallow takes (card: "How long a black hole takes to swallow a smaller one it touches")
    make: sink
    template: { merge: true, attract: 0.001, ... }
```

- Horizon: a well without a body uses its visible dark core (`lattice.core`:
  `core.size` x clamp(`lattice.wells` x strength, 0, 0.9) x radius) as its rim.
  When rims touch, the bigger rim survives (as for `merge`).
- The swallowed hole is drawn from its own path into the survivor's centre
  over `swallow` seconds (smoothstep), its pull (funnel, core, squeeze)
  falling to nothing and its reach to 30 %; then it is gone and its matter and
  mass are handed over. It takes no further part in pulls or merges.
- A spawned survivor grows over the same time by the swallowed hole's pull
  (added) and reach (areas added: sqrt(r1^2 + r2^2)), and rings like a struck
  bell: pull x (1 + 0.6 w), reach x (1 + 0.25 w), w = `ringdown` x sin(2 pi
  `ring_freq` t) x exp(-1.5 t / `swallow`) (`ringdown` 0: a gentle 0.3 at 1 /s).
  An authored survivor does not grow this way (its `mass` still does).
- Merge times are printed with `MUSIXVID_LOG_SWALLOW=1`.

### Black holes dying away (`fade_out`, `ringdown`, `ring_freq`)

Spawned wells (`make: sink`) normally vanish when their `life` ends. With
`fade_out` they linger that many extra seconds and die away instead:

```yaml
spawners:
  - id: wells
    life: 9bars
    fade_out: 5      # seconds it takes to die away (0 = off: it just ends)
    ringdown: 0.45   # how much it wobbles as it dies (0..1)
    ring_freq: 0.9   # wobbles per second
    make: sink
```

- Its pull (so the funnel's depth, the `lattice.core` ball and its photon
  ring) falls smoothly to nothing (flat at both ends); its reach shrinks to
  70%. The `lattice.feed` squeeze (`inflow`/`letgo`) and the grains it sends
  back out (`radiate`) follow it down, so nothing springs back when it is gone.
- `ringdown`: decaying wobbles of size and depth on the way down, starting
  from zero; scaled by the hole's strength (pull 1 or more = full wobble), so
  strong holes are bouncier and weak ones just fade.
- A pure function of the playhead (seek-safe). A dying hole still counts
  towards `max`. Don't also ease the template's `strength` out with `age`.
- On the spawner card: "How long a black hole takes to die away", "How much
  it wobbles as it dies", "How fast it wobbles".

### Formations (`formation:`)

An emitter spawner with a `formation:` block throws out a faint figure of
particles on each event: an improbable shape, picked at random per hit. The
figure starts just in front of the camera lens (a little off the middle, big
on screen), flies away and gently down (straight ahead, or in a seeded
direction within `spread` degrees of it), and over `hold` beats melts into
ordinary matter: each speck drifts off along its own direction, ever faster,
so the shape is soft from the start and diffuses with no moment of breaking.
While held it has its own (template) colour, turning into its matter's look
as it melts, and it gets no doppler shift (a blue grain half-turned amber
reads mauve). Off when absent.

With `charge` above 0 the drive builds up instead of firing on every hit:
each hit at or above `threshold` adds `charge` x its strength to a store,
the store leaks `leak` per second, and when it reaches `release` one shape
leaves (sized and brightened by how far the store overshot) and the store
empties. Worked out from the event list, so live, `--snapshot` and `--video`
release at the same times. `MUSIXVID_RELEASES=1` prints the release times.

```yaml
spawners:
  - id: drive
    on: other
    threshold: 0.2
    max: 8
    life: 2bars
    formation:
      shapes: [mobius, trefoil, penrose, klein, impossible_cube, key, chair, teacup]   # default: all
      hold: 1          # beats it holds together (default 1)
      size: 0.5        # on screen at full strength, 1 = picture height (default 0.5)
      count: 800       # particles at full strength (default 800)
      faint: 0.6       # 0 = the template's full brightness .. 1 = invisible (default 0.6)
      off_centre: 0.5  # how far from the middle it starts, 0 centre .. 1 edge (default 0.5)
      speed: 1.0       # forward speed, scene units per second (default 1)
      scatter: 0.08    # how fast specks drift apart while it melts (default 0.08)
      spread: 0        # cone half-angle (degrees, up to 80) of flight directions (default 0)
      charge: 0        # build-up per hit x strength; 0 = every hit throws a shape (default 0)
      leak: 0.1        # build-up lost per second (default 0.1)
      release: 3       # build-up that releases one shape (default 3)
    make: emitter
    template:
      pos: [0, 0, 0]   # unused
      rate: 0          # the figure is all the matter it makes
      matter: dust     # its particles' look, colour, size, life, weight come from here
```

- The hit's strength sets the size (60-100 %), the count (35-100 %) and the
  brightness (40-100 %). Everything is seeded by the hit, so `--snapshot` and
  `--video` renders show the same figures every time.
- The CPU writes the figure straight into the particle buffer (with a slight
  per-speck blur); a held particle ignores every force but its own drift.
- Needs `make: emitter`. Only the template's colour, size, life, shape,
  weight, `grounded` and `matter` are used.
- On the spawner card: "How long a shape holds together (beats)", "How big
  shapes are on screen", "How many specks make a shape", "How faint the shapes
  are", "How far off-centre shapes leave", "How fast shapes fly away", "How fast
  shapes melt into dust", "How much each synth hit builds up (0 = every hit
  makes a shape)", "How much synth builds up before the drive releases a
  shape", "How fast the build-up leaks away (per second)", "How widely shapes
  scatter in direction (degrees)". Saved on Save; Reset restores the spawner.

## Fields (global motion)

```yaml
fields:
  flow:    { scale: 2.0, speed: { from: other.rms, range: [0.05, 0.4] }, strength: 0.3 }
  drag:    0.6
  gravity: [0, -0.05, 0]
```

## Look

```yaml
palette:                      # per section label; colours are linear RGB or "#hex"
  A: ["#05060a", "#7a2c0f", "#ffd9a0"]       # dark, mid, highlight
  B: ["#020814", "#0f4a7a", "#bfe8ff"]
  default: ["#050505", "#666666", "#ffffff"]

render:
  particle: points            # v1: points; later: streaks, sprites, trails
  exposure: { from: mix.rms, range: [0.6, 1.4] }
  bloom: { intensity: 0.8, threshold: 1.0 }
  background: "#000000"         # or a fade between two colours, see below

post:
  vignette: 0.3
  chromatic: { hits: drums, envelope: [0.0, 0.15], range: [0, 0.006] }
  grain: 0.05
  shake: 0
```

**Colours that follow the song.** `render.background` and `depth.fog.color` take a plain colour
(`"#rrggbb"` or `[r, g, b]`) or a fade between two colours: `{ mix: [first, second], by: <value> }`.
`by` is any value (bindable); 0 gives the first colour, 1 the second, in between a blend
(clamped to 0..1). E.g. a night sky that warms towards sunrise over the song, and fog that
follows it:

```yaml
render:
  background: { mix: ["#02040a", "#ff9a4d"], by: { from: song.progress, curve: 2 } }
depth:
  fog: { density: 0.2, color: { mix: ["#000000", "#5a2a10"], by: song.progress } }
```

The cards and inspector show a mixed colour as "a mix of two colours" (edit the colours in
the file; the inspector still edits `by`).

### Matter shading (`fluid:` keys, colour and brightness only)

All default off, so scenes without them look exactly as before. Plain numbers or bindings.
Scene card (shown when the scene has a `fluid:`), saved on Save, reset with the Scene card.

| key | default | what it does | card label |
|---|---|---|---|
| `doppler` | 0 (off) | 0..1. Matter coming towards the camera (measured against the drifting flow) turns icy blue-white (`#e8f0ff`) and a little brighter; going away, red-orange (`#ff9050`) and dimmer. Deep in a well's dent it reddens and fades more (gravitational redshift); up a white hole's spike it cools a little. Hue shifts keep brightness (no violet in between). | *How much the dust's colour follows its motion* |
| `doppler_speed` | 1 | speed (units/s) that gives the full shift | *How fast it must move for the full colour change* |
| `horizon_fade` | 0 (off) | 0..1: how much matter fades between `horizon_start` and `horizon_end` (distance from the camera, default 5 and 12) | *How much far-away dust fades out*, *How far away the fade starts*, *How far away the fade is complete* |
| `glow_cap` | 0 (off) | 0..1: a soft knee on piled-up matter (each grain dimmed by how crowded it is; the soft mass by its brightness), so dense clumps stop glowing like orbs. Higher = a lower, harder knee. | *How much bright clumps of dust are held back* |

### The world's shape (`world:`)

The whole world can be drawn on a very big, very gentle saddle: flat up close, the bend
showing only at scale, towards the horizon. Height is offset by
`bend * (a^2 - b^2) / (2 * bend_radius)`, where (a, b) is a point's offset from the camera's
ground position along / across the `bend_angle` axis: up (towards the camera side, +z) along
it, down across it. Centred on the camera, it looks the same wherever the camera travels.
It applies to everything drawn in the world (grid lines, wells and spikes, matter, particles,
bodies) at the final drawing step only: the simulation and all motion stay flat. Default off.
Plain numbers or bindings; Scene card, saved on Save, reset with the Scene card.

| key | default | what it does | card label |
|---|---|---|---|
| `bend` | 0 (flat) | 0..1: how much of the curvature of `bend_radius` is used | *How much the world bends* |
| `bend_radius` | 100 | radius of curvature in scene units: bigger is gentler | *How big the bend is (bigger is gentler)* |
| `bend_angle` | 0 | the axis that bends up, in degrees from +y (ahead), turning towards +x. A fixed world direction, so the saddle does not swing round when the camera turns. | *Which way the world bends up (degrees from ahead)* |

### Background haze (`container:`)

A soft, dark haze behind everything, so the world feels held inside
something instead of floating in a void. It is computed per pixel from the
viewing direction (fbm noise, no sprites) and drawn first. Off unless
`strength` > 0 (scenes without it render exactly as before). On the
"Background haze" card (toolbar 🌫 Haze). Every number can follow the music.

```yaml
container:
  strength: { from: level, range: [0.04, 0.12] }  # brightness at full presence (keep it small)
  tones: 2               # how many tones (swirls) wrap round the camera (1-8)
  colors: ["#4a78d0", "#6a4a30"]  # optional; default: the palette from mid to highlight
  rainbow: false         # true: every hue wraps continuously round the camera
  wrap: horizon          # horizon | above_below (light above, S-shaped border) | sphere (spirals to two poles)
  scale: 1.0             # pattern size: bigger = more, smaller swirls
  drift: 0.3             # turns per minute (integrated: a music-driven speed never jumps)
  softness: 0.6          # how fuzzy the borders between tones are, 0..1
  grid_fade: 0.0         # how much the far grid fades into the haze, 0..1
  presence: always       # always | build (0.04 at the start -> 1 at the end of the song) | flash (only `flash`)
  flash: 0               # presence added on top, e.g. { from: bass, curve: 3, range: [0, 0.5] }
```

With two tones and `horizon` it is a faint allusion to a yin-yang seen
edge-on from inside (never a drawn symbol). Example: `scenes/haze-rainbow`
(rainbow, `sphere`); `scenes/cruise-fluid` (two tones, builds up).

### Fractals (`fractal:`)

Full-screen fractals, drawn just after the haze and behind everything else.
A list of up to 4, drawn in order; no `fractal:` means none (scenes without
it render exactly as before). Works in any scene, with or without grid and
matter. On the "Fractal" card (toolbar ❄ Fractal). Every number can follow
the music.

```yaml
fractal:
  - kind: julia            # julia | mandelbrot | burning_ship
    center: [0, 0]         # the point in the middle of the screen
    zoom: 0                # +1 = twice as close; 0 shows the whole shape
    rotation: 0            # degrees
    iterations: 200        # detail near the edge; deeper zooms need more (slower to draw)
    c: [-0.8, 0.156]       # julia only: its shape. Move it slowly and the lace morphs
    power: 2               # 2 = the classic shapes; 3, 4... grow more arms
    colors: ["#03020a", "#1b2a6b", "#f2e6b0"]  # up to 8, used as a loop; default: the palette
    color_cycle: 0         # slides the colours along (1 = once round all of them)
    color_density: 0.05    # how tightly the colours are packed
    smooth: true           # false: stripes instead of a smooth blend
    strength: 0.5          # brightness (0 = off); with `blend: over`, how opaque
    blend: add             # add (light) | over (covers the haze)
    edge_glow: 0.5         # extra light on the fine threads at the edge
    interior: 1            # how dark the inside is, 0..1
```

**How deep can it go?** The graphics card works with about 7 digits here, so
past `zoom` 14-15 the picture starts to turn blocky.

**Speed:** each pixel repeats a sum up to `iterations` times, four times over
for smooth edges. The black inside always costs the full count, so a big dark
area with many `iterations` is the slowest case.

Examples: `scenes/fractal-julia` (morphs with the bass, colours step on each
hit) and `scenes/fractal-dive` (a dive that lasts the whole song).

## Lattice (background grid)

An optional faint grid of vertical and horizontal lines behind everything. No `lattice:`
section means no grid. Every field is optional, and every number is a value (bindable).

```yaml
lattice:
  spacing: 0.12                   # scene units between lines (default 0.2; a constant must be > 0)
  color: "#4a78d0"                # like render.background (default a dim blue)
  intensity: { from: mix.rms, smooth: 0.25, range: [0.25, 0.6] }   # brightness, HDR (default 0.3)
  pos: [0, 0, -0.3]               # centre; negative z sits behind the particles (default [0, 0, 0])
  size: 0                         # [width, height] or one number; 0 = fill the frame (default)
  wave:                           # each line slides sideways: sin(time * speed + line_pos * 2pi / wavelength) * amplitude
    amplitude: { from: mix.rms, smooth: 0.25, range: [0, 0.04] }   # scene units (default 0 = still)
    speed: { from: mix.rms, smooth: 0.25, range: [1.5, 3.5] }      # radians per second (default 1.5)
    wavelength: 8                 # scene units between lines that sway in step (default 8)
  wells: 0.35                     # how far sinks dent the grid (default 0 = flat)
  scroll: [0.25, 0]               # endless drift, lines per beat [sideways, forwards] (default [0, 0])
```

- The grid is centred on `pos` (a line always runs through the centre) and lies in the plane
  z = `pos.z`, facing the default camera. It is drawn additively into the HDR image before the
  particles, so it gets bloom, exposure and fog like everything else, and follows the camera in
  both projections. `time` for the wave is the track position, so it pauses with playback.
- `size: 0` covers what the camera sees at the grid's depth (landscape or portrait), with a
  margin; the edges fade out so there is no hard border. A fixed `size` is in scene units.
- **Wells**: every sink (up to 8) pulls nearby grid lines towards itself, within about its
  `radius`, by `wells × strength` (capped so lines bunch up but never cross; negative strength
  pushes them apart). With a perspective camera the grid also dips away from the viewer at each
  sink, so sinks read as gravity wells in a sheet of space. Lines glow a little brighter inside a well.
- The wave reproduces a classic "breathing grid": bind `amplitude` and `speed` to a smoothed
  level (e.g. `{ from: mix.rms, smooth: 0.25 }`). 0.04 units is about 15 px at 720p.
- **Drift**: `pos` x / y move the whole grid; on the grid card they are *Drift sideways* and
  *Drift forwards*, whose ♪ menus also offer *stereo balance* (`mix.pan`) and *towards the
  action* (`focus.x` / `focus.y`, see [camera.follow](#following-the-action-camerafollow)).
- **Scroll**: `scroll` slides every line continuously, in lines per beat (negative = the other
  way), following the beat grid. It wraps after one line spacing, so it looks endless (no need
  for an `lfo: saw` on `pos`). Bindable, e.g. `scroll: [{ from: mix.rms, range: [0, 1] }, 0]`
  scrolls faster when it's loud. Pauses with playback.
- **Fade far lines evenly** (`thin_even: true`, default false; Grid card *Fade far lines evenly
  in both directions*): with `thin`, each line normally fades by its own on-screen gap to the
  next parallel line, so the lines across the view fade long before the lines towards the
  horizon. `thin_even` fades both by the cell's smaller on-screen side, so the far grid fades
  out as whole squares.
- **Black-hole cores** (`core: { size, ring }`, plain numbers; default off; Grid card *How big a
  black hole's dark core is* and *How bright the ring at its edge is*): every sink that pulls
  (a black hole, with `wells` > 0) gets a solid black sphere resting in its funnel, its
  radius `size` x the funnel's depth (`wells` x strength, at most 0.9, x radius), so it grows
  and shrinks with the hole. It hides everything inside and behind it from every angle (grid
  and funnel lines, white-hole spikes, dust, soft matter, spray); what is in front still draws
  over it. `ring` (default 0.5, 0 = none) is a thin warm-white photon ring just outside its
  edge. At most 8 cores. E.g. `core: { size: 0.4, ring: 0.35 }`. Bodies (`body:`) are not
  hidden by a core.
  - **Glow of a feeding hole** (`core: { glow, lopsided, width, fade_grid }`, plain numbers;
    Grid card *How brightly a feeding black hole's edge glows*, *How lopsided the glow is
    (brighter where matter comes towards us)*, *How wide the glow is*, *Fade the grid lines into
    the dark core*). `glow` (default 0 = off): a soft halo just outside the core in the disc
    matter's colour (`well_color`), warm white at the very edge, fading outwards over `width`
    (default 0.08) of the radius. It is as bright as the hole is swallowing right now: its
    smoothed eaten rate from the GPU (needs `feed.radiate` and `feed.give_back` > 0, which give
    the holes an eating core); without those counts (`--deterministic`, or no eating core) its
    `feed` level (0..1, grows while it feeds) x its pull. A starving hole stays black.
    `lopsided` (default 0.6, 0 = even): Doppler beaming - brighter on the side where the matter
    swirling round the hole (the sense `fluid.spin` turns it) comes towards the camera, dimmer
    where it goes away; seen from straight above it is even. `fade_grid` (default 0 = off): grid
    lines fade out over that share of the radius as they near a core. E.g.
    `core: { size: 0.4, ring: 0, glow: 0.6, lopsided: 0.5, width: 0.08, fade_grid: 0.3 }`.
- **Colour near holes** (`hole_tint: 0..1`, default 0 = off; plain number): down a well's
  dent the lines warm towards `well_color` (default `"#ffb070"`, the warm dust: a redshift),
  up a white hole's spike (`emitters[].spike`) they cool towards `spike_color` (default
  `"#e8f0ff"`, icy white: a blueshift) and brighten a little. Mixed in Oklab; the redshift
  goes blue -> a desaturated warm -> `well_color` (never through violet/lilac), turns sharply
  part way down the funnel and is fully warm below (hole_tint ~0.75 already reaches it), and
  keeps most of the line's brightness. Colour only: the shape doesn't change.
  Grid card: *How much the lines change colour near holes*, *Colour deep in a black hole*,
  *Colour at a white hole's tip*.
- Lines are 1 pixel wide. See `scenes/lattice-demo/` for a full scene.

### The grid grows from swallowed matter (`lattice.feed`)

Off unless present. Every well that pulls (strength > 0) "feeds" the grid round itself; the
pull stands in for the matter it swallows. With more feeding, extra lines appear between the
old ones: first every cell splits in two (fed 1), then in four (fed 2). The finer patch
spreads outward, its new lines start bright and settle, and once the well stops feeding (or is
gone) the patch glides on with the grid and fades back. Fine lines that would sit closer than
a few pixels on screen fade out (no shimmer). At most 8 patches. Plain numbers, not bindable.

```yaml
lattice:
  feed:
    rate: 0.3      # fed per second per unit of pull (default 0.3)
    radius: 1.0    # widest reach of the finer mesh, scene units (default 1.0)
    spread: 0.3    # how fast it spreads outward, units per second (default 0.3)
    fade: 6        # seconds to fade back once feeding stops (default 6)
    bright: 1.0    # extra brightness of fresh lines (default 1.0)
    radiate: 0     # most grains per second a well sends back out (default 0 = none)
    give_back: 0.1 # share (0..1) of the matter a well swallowed that it may send back (default 0.1)
    matter: dust   # matter state of those grains; looks like the first emitter of that matter
    wide: 0        # units/s a front of finer grid spreads over the WHOLE grid (default 0 = patches only)
    relax: 30      # with `wide`: seconds the whole grid takes to relax back to normal
    inflow: 0      # how hard holes squeeze the grid: 4 x this many halvings at a hungry hole's core (default 0 = off)
    letgo: 8       # with `inflow`: seconds a hole takes to let the grid go once it stops feeding (default 8)
```

`radiate` (Hawking-like): a black hole never starts matter, it only gives back part of what it
has swallowed. With `radiate` > 0, each pulling well swallows the free particles that reach its
core (the inner 15 % of its radius): they vanish, and the GPU counts their weight per well
(read back a frame late). `give_back` of that goes into the well's store, which starts at
zero. While the store holds something, the well is a slow, faint emitter circling just outside
it, sending tiny grains outward (at most `radiate` a second, emptying the store over about a
second); each grain sent is taken from the store, so a well never sends back more than
`give_back` of what it ate. When a well dies or is swallowed (finale), its store goes with it.
It needs an emitter with the same `matter` to copy its look from. Scene card (grid):
"How much dust black holes send back out" (`radiate`) and "How much a black hole gives back
of what it swallowed" (`give_back`).

`wide` (> 0) makes the finer grid spread over the whole of spacetime instead of a patch: from
each feeding well a front moves outward at `wide` units per second (and keeps moving, like a
ripple, after the well stops), half lines leading and quarter lines a few units behind, each
fading in smoothly. While any well feeds, the whole grid also slowly grows finer (as fast as a
front would cross ~15 units), so with enough feeding it covers the entire plane. Once feeding
stops, everything relaxes back to the normal spacing over `relax` seconds. `radius`, `spread`
and `fade` are not used then. The extra lines are fainter than the normal ones and dissolve into
the distance with `thin`.

`inflow` (> 0) makes every pulling well squeeze spacetime. There is one grid and nothing extra
is drawn: round each well (out to 2.5 x its `radius`) the grid's own lines are pulled in towards
the core, so they bunch up there and the grid looks finer near the hole. A point at distance rho
from the well moves to rho x 2^(-a^2 u), where a eases from 1 (inside 0.15 x the reach) to 0 at
the reach with zero slope: the core is squeezed evenly by u halvings, the far grid is untouched,
there is no edge, and lines never cross. u follows the well's feeding: while its dent
(`lattice.wells` x strength) is at least half deep it tightens towards 4 x `inflow` halvings
(a shallower one less) over about 2.5 s, so the lines visibly slide in; once it stops it lets go
over `letgo` seconds. Lines fade where the squeeze brings them closer on screen than `thin` (or a
small default with `thin` off), so the core never turns into a solid blob. The dents, white-hole
bumps, `thin` and `wide` all still work on the squeezed grid. With `inflow` and no `wide`, the
square patches of finer grid are not drawn. The old key `finer` (from the earlier endless-zoom
inflow) is still accepted and ignored. In the Grid card: "How hard holes squeeze the grid" and
"How slowly it lets go".

### Terrain: mountains and a winding valley (`lattice.terrain`)

The grid rises into mountains either side of a **winding valley**, and the camera flies along
the valley, round the peaks (never over them). It assumes the landscape layout of
`scenes/water/`: **x = left/right, y = ahead, z = up**, the grid flat at `pos` z, and a
forward `scroll` (e.g. `[0, -2]`) as the flying speed. Every number is a value (bindable).
Give the camera `up: [0, 0, 1]` (see [Camera](#camera)) so the horizon stays level while it
steers into the bends.

```yaml
lattice:
  spacing: 0.125
  scroll: [0, -2]            # flying speed: the land glides past with the lines
  size: [30, 40]
  terrain:
    height: 1.1              # mountain height (0 = flat; default 1)
    roughness: 0.5           # 0 smooth hills .. 1 jagged (0.5)
    valley_width: 1.0        # width of the flat valley floor (1)
    wind: 1.0                # how far the valley swings left / right (1)
    bend_every: 7            # typical distance between bends (6)
    seed: 3                  # another whole number = another landscape (1)
    snow_line: 0.85          # lines above this height are snow; 0 = no snow (0.8)
    low_color: "#2f7a33"     # low slopes (default green)
    high_color: "#7a6a58"    # high slopes (default brown-grey)
    snow_color: "#ffffff"
    steer: 0.8               # how strongly the camera turns into the bends (0.7)
    look_ahead: 3            # how far ahead it looks to see where the valley goes (3)
```

- **The land.** The valley's centre line is two slow sines (bends every `bend_every`, swinging
  up to `wind` sideways). The floor (`valley_width`) is exactly flat at the grid's height: the
  grid's own `color` shows there (the sea / river). Outside it the land rises over a shoulder
  into mountains, lumpy with smooth noise (`roughness`), and **taller on the inside of each
  bend**, so the valley visibly curves round a peak. Lines are coloured by height: `low_color`
  → `high_color` up to the snow line, `snow_color` above it (all times the grid's
  `intensity`). Sinks still dent the land (`wells`).
- **The path.** The camera (and what it looks at) slides sideways onto the valley floor under
  it, and turns towards the valley `look_ahead` further on (`steer` 0 = only slide, looking
  straight ahead; 1 = look along the valley). The world itself is not moved: only the view is,
  so the grid, particles and bodies all stay in step. A camera `follow` or `moves` adds on top.
- **Seek-safe.** The land scrolls `scroll × spacing` units per beat. With a steady scroll and
  spacing its position depends only on the playhead (seeking lands on the right spot). A scroll
  speed that follows the music is summed frame by frame, so after a seek it is close, not exact.
- The same height function exists twice: `engine/src/terrain.rs` (places things, steers the
  camera) and `engine/shaders/lattice.wgsl` (draws the grid). A test checks they still match.
- **Cards**: the **⛰ Land** toolbar button (or *Mountains and valley…* on the Grid card) opens
  the Land card: *Turn on mountains and a valley*, then mountain height, roughness, snow line,
  the three colours, landscape number, valley floor width, how far it winds, distance between
  bends, and the Path: steer into the bends, look ahead. Save writes the `terrain:` block.
- Place things on the land with `valley:` / `ground:` positions (see [Positions](#positions)).

## Bodies

Emitters, sinks and vortices are invisible points unless they have a `body:`: a shape drawn at
the entity's position, following it as it moves. No `body:` means invisible. Every field is
optional; every number is a value (bindable) except `shape`.

```yaml
sinks:
  - id: well
    pos: { around: [0, 0], radius: 0.8, angle: { lfo: saw, period: 16bars, range: [0, 360] } }
    strength: { from: bass.rms, range: [0.4, 2.5] }
    body:
      shape: blob                 # circle (default), polygon, star, blob, tree, cactus, cloud
      sides: 6                    # polygon corners / star points (default 6, star 5; at least 3); tree crown / cactus arms, see below
      size: { from: bass.rms, envelope: [0.03, 0.4], range: [0.09, 0.14] }  # radius, scene units (default 0.05)
      rotation: 0                 # degrees, counter-clockwise (default 0)
      color: { hue: 0.6, sat: 0.35, value: 1.0, intensity: 2.5 }  # rim colour, like emitter colour (default white, 1)
      variant: 2                  # plants and clouds: which tree / cactus / cloud outline (default: from sides, see below)
      # plants only (tree, cactus), see below:
      trunk_color: { hue: 0.08, sat: 0.6, value: 0.4 }  # tree trunk colour, same format as color (default = color)
      morph: 0                    # 0 = this plant .. 1 = turned into the other plant (default 0)
      morph_variant: 1            # which outline of the other plant morph turns into (default = variant)
      line_width: 0.08            # rim thickness as a fraction of size (default 0.1)
      fill: 0                     # inside brightness as a fraction of the rim colour (default 0 = hollow)
      shade: 0.9                  # how much the inside darkens what is behind, 0..1 (default 0)
      wobble: 0.15                # outline morph, fraction of size (default 0; blob 0.15)
      wobble_speed: 0.25          # morph cycles per second (default 0.3)
      sphere: false               # true: a solid dark ball inside the rim (default false; not bindable)
```

- **Shapes**: `circle`; `polygon` with `sides` corners (one corner points up: `sides: 3` is a
  triangle, `sides: 4` a diamond, `rotation: 45` makes it a square); `star` with `sides`
  points; `blob`, a circle whose outline morphs organically. `wobble` works on every shape
  (a wobbling star or triangle); `blob` just turns it on by default. `sides` is rounded.
- **Plants** (`tree`, `cactus`): flat, minimal outlines in the same rim/fill style, made to
  stand on a ground. Their **base sits on the entity's position** (not centred on it) and they
  are `2 × size` tall, about `1.5 × size` wide; `rotation` turns them about the base (a lean).
  `tree` is a narrow trunk under a round crown; `sides` below 5 (e.g. `sides: 3`) gives a
  conical pine crown instead (default 6: round). `cactus` is a saguaro column with `sides`
  arms: 0, 1 or 2 (default 2; for plants `sides` may be below 3). On plants `wobble` is a
  **sway**: the outline bends sideways, the base stays put and the top moves by
  `wobble × size` (try 0.1–0.2, `wobble_speed` 0.2–0.4). `sphere` is not meant for plants.
- **Plant variants** (`variant:`, a value, so it can be bound): which outline of the family.

  | variant | `tree` | `cactus` |
  |---|---|---|
  | 0 | round crown on a trunk | saguaro (`sides` = arms, 0–2) |
  | 1 | pine (triangle crown) | barrel (squat drum with a flower) |
  | 2 | palm (thin bent trunk, drooping fronds) | prickly pear (stacked paddles) |
  | 3 | bush (low clumps, no trunk) | organ pipe (several columns) |
  | 4 | willow (dome with hanging strands) | |
  | 5 | poplar / cypress (tall narrow flame) | |

  The number is rounded down and wraps around (a tree's 6 is 0 again), so a spawner can pick
  at random per instance: `variant: { from: seed, scale: 6 }` (trees) or `scale: 4` (cacti).
  Without `variant:` it works as before: a tree with `sides` below 5 is a pine, else round; a
  cactus is a saguaro.
- **`morph:`** (0..1, bindable, default 0) melts a plant into the other family: 0 is the body's
  own shape, 1 is the other plant (a tree becomes a cactus, a cactus a tree), in between a
  smooth blend of the two outlines; the trunk colour fades with the trunk. The other plant's
  outline is `morph_variant:` (same numbering as that family; default: the same number as
  `variant`, wrapped). E.g. a tree that dries out into a cactus as a running total falls:

  ```yaml
  body: { shape: tree, variant: { from: seed, scale: 6 }, morph_variant: 0, morph: { from: dryness, clamp: [0, 1] } }
  ```
- **`trunk_color:`** (same format as `color`, bindable): the colour of a tree's trunk, with
  `color` the crown, e.g. brown under green. Default: the same as `color` (one colour, as
  before). Cacti and the bush have no trunk: they are all `color`. `fill` applies to both parts.
- **`cloud`**: a cumulus silhouette, several overlapping round puffs melted onto a flat
  bottom, about 2.5 × wider than tall. Centred on the entity's position; it is `2 × size`
  wide and about `0.8 × size` tall (so `size` is half its width). `variant:` (same rules as
  plants: rounded down, wrapped; `{ from: seed, scale: 4 }` picks at random) chooses the puff
  layout:

  | variant | `cloud` |
  |---|---|
  | 0 | cumulus: rising to a round top just off centre |
  | 1 | towering: one tall heap in the middle |
  | 2 | flat: a long low row of small puffs (stratocumulus) |
  | 3 | twin heaps with a dip between them |

  `wobble` makes each puff swell and shrink on its own slow beat (it billows rather than
  stretching; try 0.2–0.3 with `wobble_speed` 0.05–0.1). `fill` and `shade` work as usual
  (fill ~0.9 and shade 0.5–0.9 make a solid, matt cloud that hides the sky); the edge of the
  fill is soft, the bottom is drawn a little darker than the tops, and `line_width: 0` drops
  the outline altogether (other shapes always keep a thin rim). Leave `sphere` off. On a sink
  with `merge`, the horizon is still a circle of radius `size` round the centre, i.e. as wide
  as the cloud but taller than it: clouds stacked above each other "touch" before their
  outlines do.
- `variant` on a shape other than a plant or `cloud` is an error, and so are `morph`,
  `morph_variant` and `trunk_color` on a non-plant shape.

  ```yaml
  # A pine that grows over the song (see `accumulate`) and sways gently.
  body: { shape: tree, sides: 3, size: { accumulate: { from: mix.rms }, scale: 0.004, clamp: [0.02, 0.12] }, wobble: 0.15 }
  ```
- **Look**: the rim adds light (an `intensity` above about 1 blooms). `fill` adds the same
  colour inside, so `fill: 1` is a solid glowing shape. `shade` darkens whatever was drawn
  behind it (background, lattice): a high `shade` with a bright rim reads as a dark hole.
- **`sphere: true`** (sinks; a black hole): the inside becomes an opaque dark ball, near black
  in the middle with a faint glow of the rim colour towards its edge; the rim and its wobble
  stay on the edge. The ball covers the lattice behind it (`shade` is then ignored) and, on a
  sink, hides every particle behind it: the far side of an accretion `disc` passes behind the
  hole, the near side in front, whatever the camera angle. It is tested as a true ball of
  radius `size`, so the hidden area matches the drawn circle. On an emitter or vortex the ball
  is drawn but hides nothing. Use `circle` or `blob`: other shapes still occlude as a circle.
- Bodies face the camera, shrink with distance in perspective, fade in depth fog, and are
  drawn after the lattice and before the particles, so particles stay visible on top. The
  wobble runs on track time, so it pauses with playback. Up to 32 bodies (one per entity).
- **Pulsing on events** needs no special field: bind `size` (or `intensity`) with `hits` and an
  `envelope`, e.g. a body that kicks on each drum hit:

  ```yaml
  body: { shape: polygon, sides: 6, size: { hits: drums, envelope: [0.005, 0.2], range: [0.035, 0.06] } }
  ```

See `scenes/lattice-demo/` for dark wells on the sinks and a pulsing emitter.

## Errors and hot reload

- Errors name the file, line and field (`scene.yaml:42 sinks[0].strength: unknown signal "bas.rms"`).
- A scene that fails to load or validate leaves the previous scene running; the error shows in the overlay.
- Unknown signals are an error; unknown fields are a warning (so typos are caught but newer scenes still load).
