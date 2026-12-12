//! The drive's newer flat shapes (cosmos, life, things), as outline data.
//!
//! Each shape is a few polylines in roughly [-1, 1] (x right, y up). A
//! line whose last point is its first is closed: its inside can hold a
//! sparse fill (`edge` below 1). `ghost` areas are filled but not drawn.

use super::circle;
use std::f32::consts::{PI, TAU};

type Line = Vec<[f32; 2]>;

pub struct Flat {
    pub lines: Vec<Line>,
    pub ghost: Vec<Line>,
}

/// An ellipse turned by `rot` radians, closed.
fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32, rot: f32) -> Line {
    let (s, c) = rot.sin_cos();
    (0..=32)
        .map(|i| {
            let a = TAU * i as f32 / 32.0;
            let (x, y) = (rx * a.cos(), ry * a.sin());
            [cx + x * c - y * s, cy + x * s + y * c]
        })
        .collect()
}

/// A lumpy closed circle (tree crown, cell membrane).
fn lumpy(cx: f32, cy: f32, rx: f32, ry: f32, lumps: f32, amp: f32) -> Line {
    (0..=72)
        .map(|i| {
            let a = TAU * i as f32 / 72.0;
            let r = 1.0 + amp * (lumps * a).sin().abs();
            [cx + rx * r * a.cos(), cy + ry * r * a.sin()]
        })
        .collect()
}

/// A closed outline from its right half (traced top to bottom), mirrored.
fn mirror(half: &[[f32; 2]]) -> Line {
    let mut out = half.to_vec();
    out.extend(half.iter().rev().map(|p| [-p[0], p[1]]));
    out.push(half[0]);
    out
}

fn star() -> Vec<Line> {
    let mut l: Line = (0..10)
        .map(|i| {
            let a = PI / 2.0 + PI * i as f32 / 5.0;
            let r = if i % 2 == 0 { 0.95 } else { 0.38 };
            [r * a.cos(), r * a.sin()]
        })
        .collect();
    l.push(l[0]);
    vec![l]
}

fn leaf() -> Vec<Line> {
    // Half-width along the leaf (t = 0 at the base, 1 at the tip).
    let w = |t: f32| 0.5 * (PI * t).sin().max(0.0).powf(0.8) * (1.0 - 0.35 * t);
    let y = |t: f32| -0.75 + 1.7 * t;
    let half: Line = (0..=20).rev().map(|i| i as f32 / 20.0).map(|t| [w(t), y(t)]).collect();
    let mut lines = vec![mirror(&half), vec![[0.0, -0.75], [0.0, 0.95]], vec![[0.0, -0.75], [0.08, -1.0]]];
    for k in 1..6 {
        let t = k as f32 / 6.5;
        for side in [-1.0, 1.0] {
            lines.push(vec![[0.0, y(t)], [side * w(t + 0.1) * 0.85, y(t + 0.1)]]);
        }
    }
    lines
}

fn flower() -> Vec<Line> {
    let mut lines: Vec<Line> = (0..6)
        .map(|k| {
            let a = TAU * k as f32 / 6.0 + 0.3;
            ellipse(0.32 * a.cos(), 0.38 + 0.32 * a.sin(), 0.24, 0.12, a)
        })
        .collect();
    lines.push(circle(0.0, 0.38, 0.11, 0.11, 0.0, TAU, 20));
    lines.push(vec![[0.0, 0.27], [0.03, -0.2], [0.06, -0.6], [0.04, -1.0]]);
    lines.push(ellipse(0.24, -0.45, 0.2, 0.07, 0.6));
    lines.push(ellipse(-0.18, -0.2, 0.2, 0.07, -0.6));
    lines
}

fn jellyfish() -> Vec<Line> {
    // The bell: a dome with a scalloped rim.
    let mut bell = circle(0.0, 0.2, 0.7, 0.68, 0.0, PI, 30);
    for k in 0..5 {
        let cx = -0.56 + 0.28 * k as f32;
        bell.extend(circle(cx, 0.2, 0.14, 0.07, PI, TAU, 6).into_iter().skip(1));
    }
    bell.push(bell[0]);
    let mut lines = vec![bell];
    for k in 0..7 {
        let x0 = -0.5 + k as f32 / 6.0;
        lines.push((0..=24).map(|i| {
            let y = 0.18 - 1.12 * i as f32 / 24.0;
            [x0 + 0.07 * (y * 9.0 + k as f32).sin(), y]
        }).collect());
    }
    lines
}

fn fish() -> Vec<Line> {
    vec![
        vec![
            [0.8, 0.0], [0.7, 0.16], [0.5, 0.3], [0.2, 0.38], [-0.1, 0.33], [-0.35, 0.18], [-0.5, 0.07],
            [-0.88, 0.42], [-0.76, 0.0], [-0.88, -0.42], [-0.5, -0.07],
            [-0.35, -0.16], [-0.1, -0.3], [0.2, -0.34], [0.5, -0.26], [0.7, -0.13], [0.8, 0.0],
        ],
        circle(0.56, 0.08, 0.05, 0.05, 0.0, TAU, 12),
        circle(0.62, 0.0, 0.27, 0.27, PI - 0.75, PI + 0.75, 10),
        vec![[0.15, 0.37], [-0.05, 0.6], [-0.3, 0.26]],
        vec![[0.05, -0.1], [-0.12, -0.42], [-0.2, -0.15]],
    ]
}

fn bird() -> Vec<Line> {
    vec![
        ellipse(0.0, 0.0, 0.36, 0.12, 0.08),
        circle(0.4, 0.08, 0.1, 0.1, 0.0, TAU, 16),
        vec![[0.49, 0.11], [0.66, 0.06], [0.49, 0.03]],
        vec![[-0.32, 0.0], [-0.72, 0.16], [-0.62, -0.03], [-0.72, -0.22], [-0.3, -0.06]],
        vec![
            [0.15, 0.1], [0.05, 0.45], [-0.15, 0.75], [-0.38, 0.95], [-0.32, 0.72], [-0.42, 0.66],
            [-0.28, 0.5], [-0.36, 0.42], [-0.18, 0.26], [-0.12, 0.1], [0.15, 0.1],
        ],
        vec![[0.1, -0.1], [-0.02, -0.42], [-0.22, -0.72], [-0.2, -0.5], [-0.28, -0.42], [-0.12, -0.12]],
    ]
}

fn whale() -> Vec<Line> {
    vec![
        vec![
            [-0.95, 0.0], [-0.85, 0.25], [-0.6, 0.38], [-0.2, 0.38], [0.2, 0.28], [0.5, 0.12], [0.75, 0.02],
            [0.9, 0.3], [1.0, 0.3], [0.88, 0.0], [1.0, -0.22], [0.92, -0.24], [0.75, -0.04],
            [0.5, -0.06], [0.2, -0.18], [-0.2, -0.28], [-0.6, -0.3], [-0.85, -0.2], [-0.95, 0.0],
        ],
        vec![[-0.95, -0.03], [-0.6, -0.12]],
        circle(-0.62, 0.02, 0.035, 0.035, 0.0, TAU, 10),
        vec![[-0.35, -0.27], [-0.2, -0.58], [-0.12, -0.25]],
        // The spout.
        vec![[-0.58, 0.42], [-0.62, 0.7], [-0.8, 0.85]],
        vec![[-0.58, 0.42], [-0.56, 0.75], [-0.6, 0.92]],
        vec![[-0.58, 0.42], [-0.5, 0.7], [-0.35, 0.82]],
    ]
}

fn hand() -> Vec<Line> {
    // Pinky to index (centre x, top y), each finger 0.18 wide.
    let fingers = [(0.33, 0.58), (0.11, 0.85), (-0.11, 0.95), (-0.33, 0.8)];
    let mut l: Line = vec![[0.3, -0.9], [0.43, -0.3]];
    for (c, top) in fingers {
        l.push([c + 0.09, 0.12]);
        l.extend(circle(c, top - 0.09, 0.09, 0.09, 0.0, PI, 8));
        l.push([c - 0.09, 0.12]);
    }
    // The thumb, out to the left.
    l.extend([[-0.45, -0.12], [-0.7, 0.12], [-0.8, 0.27], [-0.9, 0.2], [-0.78, -0.1], [-0.5, -0.5], [-0.3, -0.9], [0.3, -0.9]]);
    vec![l, circle(0.1, -0.1, 0.35, 0.3, PI + 0.5, TAU - 0.3, 10)]
}

fn human() -> Vec<Line> {
    let half = [
        [0.0, 0.57], [0.06, 0.56], [0.07, 0.5], [0.28, 0.45], [0.36, 0.35], [0.5, 0.0], [0.56, -0.16], [0.48, -0.18],
        [0.4, 0.0], [0.28, 0.24], [0.22, 0.05], [0.2, -0.12], [0.23, -0.25], [0.22, -0.6], [0.25, -0.93],
        [0.08, -0.95], [0.09, -0.6], [0.04, -0.3], [0.0, -0.28],
    ];
    vec![mirror(&half), circle(0.0, 0.73, 0.15, 0.16, 0.0, TAU, 24)]
}

fn eye() -> Vec<Line> {
    // The lids: two circle arcs meeting in points left and right.
    let a = 0.6435;
    let mut lids = circle(0.0, -0.675, 1.125, 1.125, a, PI - a, 24);
    lids.extend(circle(0.0, 0.675, 1.125, 1.125, PI + a, TAU - a, 24));
    let mut lines = vec![
        lids,
        circle(0.0, 0.0, 0.33, 0.33, 0.0, TAU, 28),
        circle(0.0, 0.0, 0.13, 0.13, 0.0, TAU, 14),
        circle(0.1, 0.1, 0.04, 0.04, 0.0, TAU, 8),
        circle(0.0, -0.3, 1.0, 0.95, 0.9, PI - 0.9, 16),
    ];
    for k in 0..7 {
        let t = a + 0.25 + (PI - 2.0 * a - 0.5) * k as f32 / 6.0;
        let (c, s) = (t.cos(), t.sin());
        lines.push(vec![[1.125 * c, -0.675 + 1.125 * s], [1.3 * c, -0.675 + 1.3 * s]]);
    }
    lines
}

fn clock() -> Vec<Line> {
    let mut lines = vec![circle(0.0, 0.0, 0.85, 0.85, 0.0, TAU, 48), circle(0.0, 0.0, 0.05, 0.05, 0.0, TAU, 8)];
    for k in 0..12 {
        let a = TAU * k as f32 / 12.0;
        let r0 = if k % 3 == 0 { 0.58 } else { 0.66 };
        lines.push(vec![[r0 * a.cos(), r0 * a.sin()], [0.76 * a.cos(), 0.76 * a.sin()]]);
    }
    // Ten past ten.
    lines.push(vec![[0.0, 0.0], [-0.33, 0.19]]);
    lines.push(vec![[0.0, 0.0], [0.52, 0.3]]);
    lines
}

fn umbrella() -> Vec<Line> {
    let mut canopy = circle(0.0, 0.05, 0.9, 0.75, 0.0, PI, 30);
    for k in 0..4 {
        let cx = -0.675 + 0.45 * k as f32;
        canopy.extend(circle(cx, 0.05, 0.225, 0.12, PI, 0.0, 8).into_iter().skip(1));
    }
    vec![
        canopy,
        vec![[-0.45, 0.05], [0.0, 0.8], [0.45, 0.05]],
        vec![[0.0, 0.92], [0.0, -0.75]],
        circle(0.15, -0.75, 0.15, 0.15, PI, TAU, 10),
    ]
}

/// A flat shape's lines, or None if it isn't one of these.
pub fn flat(shape: &str) -> Option<Flat> {
    let mut ghost = Vec::new();
    let lines = match shape {
        "star" => star(),
        "moon" => vec![
            circle(0.0, 0.0, 0.85, 0.85, 0.0, TAU, 48),
            circle(-0.3, 0.3, 0.2, 0.2, 0.0, TAU, 20),
            circle(0.35, 0.12, 0.14, 0.14, 0.0, TAU, 16),
            circle(0.05, -0.4, 0.22, 0.22, 0.0, TAU, 20),
            circle(0.48, -0.42, 0.09, 0.09, 0.0, TAU, 12),
            circle(-0.52, -0.25, 0.1, 0.1, 0.0, TAU, 12),
        ],
        "comet" => {
            // A round head, and a tail fanning out down-left that fades.
            ghost.push(vec![[0.6, 0.32], [-0.4, -0.85], [-0.95, -0.15], [0.39, 0.58], [0.6, 0.32]]);
            vec![
                circle(0.5, 0.45, 0.19, 0.19, 0.0, TAU, 20),
                circle(0.5, 0.45, 0.08, 0.08, 0.0, TAU, 10),
                vec![[0.6, 0.32], [-0.4, -0.85]],
                vec![[0.39, 0.58], [-0.95, -0.15]],
                vec![[0.45, 0.4], [-0.1, -0.12], [-0.7, -0.55]],
                vec![[0.5, 0.36], [0.15, -0.15], [-0.25, -0.65]],
                vec![[0.42, 0.48], [-0.2, 0.08], [-0.85, -0.28]],
            ]
        }
        "cell" => vec![
            lumpy(0.0, 0.0, 0.82, 0.78, 3.5, 0.06),
            circle(0.12, 0.05, 0.32, 0.3, 0.0, TAU, 28),
            circle(0.2, 0.1, 0.09, 0.09, 0.0, TAU, 10),
            ellipse(-0.45, -0.35, 0.17, 0.07, 0.5),
            ellipse(0.48, -0.42, 0.14, 0.06, -0.4),
            ellipse(-0.4, 0.45, 0.12, 0.05, -0.7),
            circle(0.12, 0.05, 0.43, 0.41, 2.0, 3.6, 10),
            circle(0.12, 0.05, 0.52, 0.5, 2.1, 3.4, 10),
        ],
        "leaf" => leaf(),
        "tree" => vec![
            lumpy(0.0, 0.32, 0.72, 0.55, 4.5, 0.12),
            vec![[-0.1, -0.2], [-0.12, -0.85], [-0.26, -0.95], [0.26, -0.95], [0.12, -0.85], [0.1, -0.2], [-0.1, -0.2]],
            vec![[0.0, -0.2], [-0.32, 0.18]],
            vec![[0.0, -0.2], [0.36, 0.22]],
            vec![[0.0, -0.1], [0.0, 0.42]],
            vec![[-0.65, -0.95], [0.65, -0.95]],
        ],
        "flower" => flower(),
        "jellyfish" => jellyfish(),
        "fish" => fish(),
        "bird" => bird(),
        "whale" => whale(),
        "hand" => hand(),
        "human" => human(),
        "eye" => eye(),
        "clock" => clock(),
        "lamp" => vec![
            vec![[-0.25, 0.75], [0.25, 0.75], [0.5, 0.2], [-0.5, 0.2], [-0.25, 0.75]],
            circle(0.0, 0.2, 0.12, 0.12, PI, TAU, 10),
            vec![[-0.04, 0.08], [-0.04, -0.7]],
            vec![[0.04, 0.08], [0.04, -0.7]],
            ellipse(0.0, -0.78, 0.38, 0.1, 0.0),
            vec![[0.2, 0.2], [0.2, -0.05]],
        ],
        "umbrella" => umbrella(),
        _ => return None,
    };
    Some(Flat { lines, ghost })
}
