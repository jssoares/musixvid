//! Sink mass: how many particles each sink holds, read back from the GPU.
//!
//! The compute shader sums the weights of the held particles per sink slot (atomic counters
//! after the spawn budget, see `cs_update`). Each frame we copy those 8
//! counters into a small staging buffer and ask wgpu to map it
//! (`map_async`). We never wait: the numbers arrive a frame or two later, and
//! two staging buffers take turns so a copy can start while the other one is
//! still being mapped. If both are busy we simply skip a frame.
//!
//! WHY keys: a GPU slot is just a position in this frame's sink list, and
//! spawned sinks shuffle slots as instances come and go. So with every copy
//! we remember which sink (`SinkState::key`) sat in each slot that frame, and
//! turn slot counts into per-key counts when the numbers arrive.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::scene::MAX_SINKS;


/// Bytes of the counters (one u32 per sink slot).
const SIZE: u64 = (MAX_SINKS * 4) as u64;

// What a map callback reports back (stored in an AtomicU8 shared with it).
const MAP_PENDING: u8 = 0;
const MAP_OK: u8 = 1;
const MAP_FAILED: u8 = 2;

enum Stage {
    /// Free to receive a copy.
    Idle,
    /// Copy recorded this frame; map it once the frame is submitted.
    Copied(Arc<[String]>),
    /// Waiting for the GPU; the callback sets the flag to MAP_OK or MAP_FAILED.
    Mapping(Arc<[String]>, Arc<AtomicU8>),
}

struct Staging {
    buffer: wgpu::Buffer,
    stage: Stage,
    /// Which copy this buffer holds (higher = newer). WHY: the two buffers
    /// take turns, so "last in the array" is not necessarily the newest.
    seq: u64,
}

pub struct MassReadback {
    staging: [Staging; 2],
    /// Number handed to the next copy.
    next_seq: u64,
    /// Counts since the last copy (what sinks ate), not a level: every ready
    /// copy is added up instead of keeping only the newest.
    sum: bool,
}

impl MassReadback {
    pub fn new(device: &wgpu::Device) -> MassReadback {
        let make = || Staging {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("sink mass readback"),
                size: SIZE,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            stage: Stage::Idle,
            seq: 0,
        };
        MassReadback { staging: [make(), make()], next_seq: 0, sum: false }
    }

    /// For counters cleared after each copy (what each sink ate): `poll`
    /// adds up every copy that arrived instead of keeping the newest.
    pub fn summing(device: &wgpu::Device) -> MassReadback {
        MassReadback { sum: true, ..MassReadback::new(device) }
    }

    /// Record a copy of the counters (at `offset` in `src`) into a free
    /// staging buffer. `keys` are this frame's sinks, slot by slot.
    /// Returns whether a copy was recorded.
    pub fn copy(&mut self, encoder: &mut wgpu::CommandEncoder, src: &wgpu::Buffer, offset: u64, keys: Arc<[String]>) -> bool {
        let Some(s) = self.staging.iter_mut().find(|s| matches!(s.stage, Stage::Idle)) else { return false };
        encoder.copy_buffer_to_buffer(src, offset, &s.buffer, 0, SIZE);
        s.stage = Stage::Copied(keys);
        s.seq = self.next_seq;
        self.next_seq += 1;
        true
    }

    /// Call right after `queue.submit`: start mapping what was just copied.
    pub fn after_submit(&mut self) {
        for s in &mut self.staging {
            // Only touch buffers holding a fresh copy: one still mapping
            // must keep its state (else it looks free while still mapped).
            if !matches!(s.stage, Stage::Copied(_)) {
                continue;
            }
            if let Stage::Copied(keys) = std::mem::replace(&mut s.stage, Stage::Idle) {
                let state = Arc::new(AtomicU8::new(MAP_PENDING));
                let flag = state.clone();
                // On error we record it, so `poll` can free the buffer
                // instead of waiting on it forever.
                s.buffer.map_async(wgpu::MapMode::Read, .., move |r| {
                    flag.store(if r.is_ok() { MAP_OK } else { MAP_FAILED }, Ordering::Release)
                });
                s.stage = Stage::Mapping(keys, state);
            }
        }
    }

    /// Non-blocking: the newest held weight per sink key, if any arrived
    /// since the last call.
    pub fn poll(&mut self, device: &wgpu::Device) -> Option<HashMap<String, f32>> {
        // Lets wgpu run finished map callbacks; never waits.
        let _ = device.poll(wgpu::PollType::Poll);
        // Snapshot each buffer's state, then decide which one to read.
        let states: Vec<(u64, u8)> = self
            .staging
            .iter()
            .map(|s| match &s.stage {
                Stage::Mapping(_, state) => (s.seq, state.load(Ordering::Acquire)),
                _ => (s.seq, MAP_PENDING),
            })
            .collect();
        let newest = newest_ready(&states);
        let mut out: Option<HashMap<String, f32>> = None;
        for (i, s) in self.staging.iter_mut().enumerate() {
            let Stage::Mapping(keys, _) = &s.stage else { continue };
            match states[i].1 {
                MAP_OK => {
                    if Some(i) == newest || self.sum {
                        let counts: Vec<u32> = match s.buffer.get_mapped_range(..) {
                            Ok(view) => bytemuck::cast_slice(&view).to_vec(),
                            Err(_) => Vec::new(),
                        };
                        let got = attribute_mass(keys, &counts);
                        out = Some(match out.take() {
                            Some(mut all) if self.sum => {
                                for (k, w) in got {
                                    *all.entry(k).or_insert(0.0) += w;
                                }
                                all
                            }
                            _ => got,
                        });
                    }
                    // An older ready copy is just stale: free it too.
                    s.buffer.unmap();
                    s.stage = Stage::Idle;
                }
                // The map failed, so the buffer is not mapped: just free it.
                MAP_FAILED => s.stage = Stage::Idle,
                _ => {}
            }
        }
        out
    }
}

/// Given each staging buffer's (sequence number, map state), the index of
/// the newest one whose data is ready to read. Pure, so it can be tested.
fn newest_ready(states: &[(u64, u8)]) -> Option<usize> {
    states
        .iter()
        .enumerate()
        .filter(|(_, (_, state))| *state == MAP_OK)
        .max_by_key(|(_, (seq, _))| *seq)
        .map(|(i, _)| i)
}

/// Raw slot counters -> held weight per sink key (pure, so it can be tested).
pub fn attribute_mass(keys: &[String], counts: &[u32]) -> HashMap<String, f32> {
    keys.iter().zip(counts).map(|(k, &n)| (k.clone(), crate::particles::weight_from_steps(n))).collect()
}

/// Where each of last frame's slots should send its held particles this
/// frame: `j + 1` = the same sink now sits in slot `j`, 0 = its sink is gone,
/// so let them go. Sent to the shader in each sink's `params.w`.
pub fn slot_remap(prev: &[String], now: &[String]) -> [f32; MAX_SINKS] {
    let mut out = [0.0; MAX_SINKS];
    for (k, key) in prev.iter().enumerate().take(MAX_SINKS) {
        if let Some(j) = now.iter().take(MAX_SINKS).position(|n| n == key) {
            out[k] = (j + 1) as f32;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn counts_follow_keys() {
        // 512 = two particles of weight 1; 64 = one of weight 0.25.
        let m = attribute_mass(&keys(&["fixed", "wells#3"]), &[512, 64, 99, 0, 0, 0, 0, 0]);
        assert_eq!(m.len(), 2);
        assert_eq!(m["fixed"], 2.0);
        assert_eq!(m["wells#3"], 0.25);
    }

    #[test]
    fn remap_keeps_mass_with_its_instance() {
        // wells#1 dies; wells#2 moves from slot 2 to slot 1; wells#4 is new.
        let prev = keys(&["fixed", "wells#1", "wells#2"]);
        let now = keys(&["fixed", "wells#2", "wells#4"]);
        let r = slot_remap(&prev, &now);
        assert_eq!(r[0], 1.0); // fixed stays in slot 0
        assert_eq!(r[1], 0.0); // wells#1's hoard is released, not handed to wells#2
        assert_eq!(r[2], 2.0); // wells#2's hoard follows it to slot 1
        assert!(r[3..].iter().all(|&x| x == 0.0));
        // And the counts read back for this frame land on the right instance.
        let m = attribute_mass(&now, &[0, 2560, 0, 0, 0, 0, 0, 0]);
        assert_eq!(m["wells#2"], 10.0);
        assert_eq!(m["wells#4"], 0.0);
    }

    #[test]
    fn newest_ready_buffer_wins() {
        // Buffer 1 holds the older copy: buffer 0 (newer) must be chosen,
        // even though it comes first in the array.
        assert_eq!(newest_ready(&[(5, MAP_OK), (4, MAP_OK)]), Some(0));
        assert_eq!(newest_ready(&[(4, MAP_OK), (5, MAP_OK)]), Some(1));
        // Still mapping or failed: not ready.
        assert_eq!(newest_ready(&[(5, MAP_PENDING), (4, MAP_OK)]), Some(1));
        assert_eq!(newest_ready(&[(5, MAP_FAILED), (4, MAP_PENDING)]), None);
    }
}
