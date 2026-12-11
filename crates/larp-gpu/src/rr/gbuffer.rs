//! Watches `OMSetRenderTargets` bindings to track the title's G-buffer pass at render
//! size (or any pass named by `LARP_RR_GBUFFER`), plus optional `LARP_RR_PROBE=<n>`
//! binding dump to inspect target formats on unknown scenes/builds.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Mutex, OnceLock};

use super::Map;

const MAX_SLOTS: usize = 8;
const MAX_CACHED_SIZES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slot {
    resource: usize,
    view_format: u32,
    format: u32,
    width: u64,
    height: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Bound {
    pub frame: u64,
    pub epoch: u64,
    slots: [usize; MAX_SLOTS],
    slot_count: usize,
    pub size: [u32; 2],
}

impl Bound {
    pub(crate) fn slot(&self, idx: usize) -> Option<usize> {
        (idx < self.slot_count).then(|| self.slots[idx])
    }
}

#[derive(Default)]
struct SizeCache {
    entries: [Option<Bound>; MAX_CACHED_SIZES],
}

impl SizeCache {
    fn record(&mut self, bound: Bound) {
        if let Some(slot) = self.entries.iter_mut().find(|e| e.is_some_and(|b| b.size == bound.size)) {
            *slot = Some(bound);
            return;
        }
        if let Some(empty) = self.entries.iter_mut().find(|e| e.is_none()) {
            *empty = Some(bound);
            return;
        }
        if let Some(oldest) = self
            .entries
            .iter_mut()
            .min_by_key(|e| e.map_or((0, 0), |b| (b.epoch, b.frame)))
        {
            *oldest = Some(bound);
        }
    }

    fn latest_for(&self, render: [u32; 2], current_epoch: u64) -> Option<Bound> {
        let matched = self.entries.iter().flatten().find(|b| b.size == render).copied()?;
        if matched.epoch == current_epoch {
            return Some(matched);
        }
        Some(matched)
    }

    fn latest(&self) -> Option<Bound> {
        self.entries.iter().flatten().max_by_key(|b| (b.epoch, b.frame)).copied()
    }
}

static LATEST: Mutex<SizeCache> = Mutex::new(SizeCache { entries: [None; MAX_CACHED_SIZES] });
static DISPATCH_EPOCH: AtomicU64 = AtomicU64::new(0);

pub(crate) fn current_epoch() -> u64 {
    DISPATCH_EPOCH.load(Relaxed)
}

pub(crate) fn advance_epoch() {
    DISPATCH_EPOCH.fetch_add(1, Relaxed);
}

pub(crate) fn latest() -> Option<Bound> {
    LATEST.lock().unwrap_or_else(|e| e.into_inner()).latest()
}

pub(crate) fn latest_for(render: [u32; 2]) -> Option<Bound> {
    LATEST.lock().unwrap_or_else(|e| e.into_inner()).latest_for(render, current_epoch())
}

pub(crate) fn pass_key(formats: &[u32]) -> String {
    let formats: Vec<String> = formats.iter().map(|&f| if f == 0 { "_".to_owned() } else { f.to_string() }).collect();
    format!("pass:{}", formats.join("/"))
}

pub(crate) fn active() -> bool {
    super::ready() || probe_frames().is_some()
}

fn probe_frames() -> Option<u64> {
    static FRAMES: OnceLock<Option<u64>> = OnceLock::new();
    *FRAMES.get_or_init(|| {
        let val = std::env::var("LARP_RR_PROBE").or_else(|_| std::env::var("DARNER_RR_PROBE")).ok()?;
        match val.trim().parse::<u64>().ok()? {
            0 => None,
            1 => Some(120),
            n => Some(n.min(10_000)),
        }
    })
}

fn probe_dir() -> PathBuf {
    std::env::var_os("LARP_RR_PROBE_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

#[derive(Default)]
struct Entry {
    count: u64,
    first_order: usize,
    last_frame: u64,
    depth_format: u32,
    depth_resource: usize,
    example: Vec<Slot>,
}

struct Probe {
    frames: u64,
    first_frame: Option<u64>,
    finished: bool,
    bindings: u64,
    entries: BTreeMap<String, Entry>,
}

static PROBE: Mutex<Option<Probe>> = Mutex::new(None);
const G_BUFFER_LIKE: (usize, u64, u32) = (3, 640, 360);

fn looks_like_gbuffer(slots: &[Slot]) -> bool {
    let mut live = 0usize;
    for s in slots {
        if s.resource != 0 {
            if s.width < G_BUFFER_LIKE.1 || s.height < G_BUFFER_LIKE.2 {
                return false;
            }
            live += 1;
        }
    }
    live >= G_BUFFER_LIKE.0
}

fn prefilter_matches(slots: &[(usize, u32)], map: &Map, has_depth: bool) -> bool {
    has_depth
        && slots.len() == map.pass.len()
        && slots.len() <= MAX_SLOTS
        && slots.iter().zip(&map.pass).all(|(&(resource, format), &expected)| {
            if resource == 0 {
                expected == 0
            } else {
                expected != 0 && (format == 0 || format == expected)
            }
        })
}

fn fits(slots: &[Slot], map: &Map, has_depth: bool) -> Option<[u32; 2]> {
    if !has_depth || slots.len() != map.pass.len() {
        return None;
    }
    if !slots.iter().zip(&map.pass).all(|(s, &f)| (s.resource == 0 && f == 0) || (s.resource != 0 && s.view_format == f)) {
        return None;
    }
    let mut size: Option<[u32; 2]> = None;
    for (_, slot) in map.slots() {
        let s = slots.get(slot)?;
        if s.resource == 0 {
            return None;
        }
        let target = [u32::try_from(s.width).ok()?, s.height];
        if *size.get_or_insert(target) != target {
            return None;
        }
    }
    size
}

fn record_probe(frame: u64, slots: &[Slot], depth_resource: usize, depth_format: u32, key: &str, frames: u64) {
    let report;
    {
        let mut guard = PROBE.lock().unwrap_or_else(|e| e.into_inner());
        let probe = guard.get_or_insert_with(|| Probe {
            frames,
            first_frame: None,
            finished: false,
            bindings: 0,
            entries: BTreeMap::new(),
        });
        if probe.finished {
            return;
        }
        if probe.first_frame.is_none() {
            if !looks_like_gbuffer(slots) {
                return;
            }
            probe.first_frame = Some(frame);
        }
        let first = probe.first_frame.unwrap_or(frame);
        if frame < first + probe.frames {
            probe.bindings += 1;
            let order = probe.entries.len() + 1;
            let entry = probe.entries.entry(key.to_owned()).or_insert_with(|| Entry {
                first_order: order,
                ..Default::default()
            });
            entry.count += 1;
            entry.last_frame = frame;
            entry.depth_format = depth_format;
            entry.depth_resource = depth_resource;
            entry.example = slots.to_vec();
            return;
        }
        probe.finished = true;
        let mut rows: Vec<_> = probe.entries.iter().collect();
        rows.sort_by_key(|(_, e)| (std::cmp::Reverse(e.count), e.first_order));
        let mut out = String::new();
        let _ = writeln!(out, "# Ray Reconstruction G-buffer probe: {} bindings across frames {first}..{}", probe.bindings, first + probe.frames);
        for (k, e) in rows {
            let _ = writeln!(out, "{}  (count={}, order={}, last_frame={}, depth={:#x} f{})", k, e.count, e.first_order, e.last_frame, e.depth_resource, e.depth_format);
            for (i, s) in e.example.iter().enumerate() {
                let _ = writeln!(out, "  slot {i}: res={:#x} view=f{} tex=f{} {}x{}", s.resource, s.view_format, s.format, s.width, s.height);
            }
        }
        report = Some((first, first + probe.frames - 1, out));
    }
    if let Some((start, end, body)) = report {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let path = probe_dir().join(format!("rr-gbuffer-{secs}.txt"));
        match std::fs::write(&path, body) {
            Ok(()) => tracing::info!(path = %path.display(), frames = format_args!("{start}..={end}"), "LARP_RR_PROBE: wrote G-buffer bindings"),
            Err(e) => tracing::warn!(path = %path.display(), "LARP_RR_PROBE: write failed: {e}"),
        }
    }
}

/// Inspects an `OMSetRenderTargets` binding with `(resource_address, rtv_view_format)` per slot.
pub(crate) fn bound(slots: &[(usize, u32)], depth_resource: usize, depth_format: u32) {
    let want_probe = probe_frames();
    let active_map = if super::ready() {
        match super::map() {
            Some(Ok(map)) if prefilter_matches(slots, map, depth_resource != 0) => Some(map),
            _ => None,
        }
    } else {
        None
    };
    if active_map.is_none() && want_probe.is_none() {
        return;
    }

    let count = slots.len().min(MAX_SLOTS);
    let mut resolved = [Slot { resource: 0, view_format: 0, format: 0, width: 0, height: 0 }; MAX_SLOTS];
    for (dst, &(resource, view_format)) in resolved[..count].iter_mut().zip(slots.iter().take(count)) {
        let Some(held) = crate::resource::held_texture(resource) else {
            continue;
        };
        let Some(host_tex) = crate::resource::host_copy_made(held.get()) else {
            continue;
        };
        // SAFETY: live host texture while `held` keeps the title resource referenced.
        let desc = unsafe { host_tex.texture.GetDesc() };
        *dst = Slot {
            resource,
            view_format: if view_format != 0 { view_format } else { desc.Format.0 as u32 },
            format: desc.Format.0 as u32,
            width: desc.Width,
            height: desc.Height,
        };
    }
    let resolved_slice = &resolved[..count];
    let frame = crate::queue::presented() + 1;
    let epoch = current_epoch();

    if let Some(map) = active_map
        && let Some(size) = fits(resolved_slice, map, depth_resource != 0)
    {
        static LOGGED: AtomicBool = AtomicBool::new(false);
        if !LOGGED.swap(true, Relaxed) {
            let formats: Vec<u32> = resolved_slice.iter().map(|s| if s.resource == 0 { 0 } else { s.view_format }).collect();
            let key = pass_key(&formats);
            let slot_desc: Vec<(usize, u32, u32)> = resolved_slice
                .iter()
                .enumerate()
                .map(|(i, s)| (i, s.view_format, s.format))
                .collect();
            tracing::info!(pass = %key, ?size, slots = ?slot_desc, "Ray Reconstruction: G-buffer pass matched");
        }
        let mut slot_addrs = [0usize; MAX_SLOTS];
        for (dst, src) in slot_addrs[..count].iter_mut().zip(resolved_slice) {
            *dst = src.resource;
        }
        LATEST.lock().unwrap_or_else(|e| e.into_inner()).record(Bound {
            frame,
            epoch,
            slots: slot_addrs,
            slot_count: count,
            size,
        });
    }
    if let Some(frames) = want_probe
        && crate::dlss::evaluated_count() > 0
    {
        let formats: Vec<u32> = resolved_slice.iter().map(|s| if s.resource == 0 { 0 } else { s.view_format }).collect();
        let key = pass_key(&formats);
        record_probe(frame, resolved_slice, depth_resource, depth_format, &key, frames);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_bound(frame: u64, epoch: u64, addrs: &[usize], size: [u32; 2]) -> Bound {
        let mut slots = [0usize; MAX_SLOTS];
        slots[..addrs.len()].copy_from_slice(addrs);
        Bound { frame, epoch, slots, slot_count: addrs.len(), size }
    }

    #[test]
    fn auxiliary_pass_does_not_overwrite_main_render_size() {
        let mut cache = SizeCache::default();
        cache.record(make_bound(100, 5, &[1, 2, 3], [2560, 1440]));
        cache.record(make_bound(100, 5, &[9, 8, 7], [1024, 1024]));
        let main = cache.latest_for([2560, 1440], 5).expect("main render size must stay cached");
        assert_eq!((main.slot(0), main.slot(1), main.slot(2)), (Some(1), Some(2), Some(3)));
        assert_eq!(main.frame, 100);
        assert_eq!(main.epoch, 5);
    }

    #[test]
    fn latest_for_returns_none_when_only_other_size_exists() {
        let mut cache = SizeCache::default();
        cache.record(make_bound(100, 5, &[9, 8, 7], [1024, 1024]));
        assert!(cache.latest_for([2560, 1440], 5).is_none());
        assert_eq!(cache.latest().map(|b| b.size), Some([1024, 1024]));
    }

    #[test]
    fn same_size_new_frame_overwrites_old_frame_and_evicts_oldest_over_cap() {
        let mut cache = SizeCache::default();
        cache.record(make_bound(10, 1, &[1], [2560, 1440]));
        cache.record(make_bound(11, 2, &[2], [2560, 1440]));
        let updated = cache.latest_for([2560, 1440], 2).unwrap();
        assert_eq!(updated.slot(0), Some(2));
        assert_eq!(updated.epoch, 2);

        for i in 1..=MAX_CACHED_SIZES {
            cache.record(make_bound(20 + i as u64, 10 + i as u64, &[i], [640 + i as u32, 480]));
        }
        assert!(cache.latest_for([2560, 1440], 15).is_none(), "oldest size must be evicted when cap is exceeded");
    }
}
