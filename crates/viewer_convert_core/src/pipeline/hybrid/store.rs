//! `HybridSpoolStore`: the `SpoolStore` contract over a RAM tier and a page tier.
//!
//! A spool is a list of RAM segments that doubles from `SEGMENT_MIN_BYTES` to
//! `SEGMENT_MAX_BYTES`; closing trims the last one. The RAM budget compares the sum of segment
//! capacities, not payload. Readers pin their spool (`delete` fails while one is alive) and copy
//! at most one I/O buffer per `read`, so no tier ever materialises a whole extent.
//!
//! When the retained RAM exceeds the budget, whole spools are spilled to pages (see
//! `Inner::spill_over_budget`). A spilled spool that is still open keeps a RAM tail of exactly
//! one page; every full tail is written as the next page and the partial one on close. The
//! budget is soft: with no victim (all pinned or already spilled) the store carries on over it.

use std::{
    collections::HashMap,
    io::{self, Read},
    sync::{Arc, Mutex},
};

use super::{
    pages::PageAllocator,
    tiers::{PageTier, RamTier, SegmentKey, storage_full},
};
use crate::{
    error::ConvertError,
    pipeline::spool_store::{
        LedgerTotals, Phase, SPOOL_IO_BUFFER_BYTES, SpoolAccounting, SpoolExtent, SpoolId,
        SpoolStore, entry_in, lifecycle_error, lock,
    },
};

pub const HYBRID_PAGE_BYTES: u32 = 256 * 1024;
pub const HYBRID_ZONE_BYTES: u64 = 1 << 30;
pub const SEGMENT_MIN_BYTES: u32 = 32 * 1024;
pub const SEGMENT_MAX_BYTES: u32 = 1 << 20;

#[derive(Clone, Copy, Debug)]
pub struct HybridConfig {
    pub ram_budget_bytes: u64,
    pub page_bytes: u32,
    pub zone_bytes: u64,
}

impl HybridConfig {
    pub const fn web(ram_budget_bytes: u64) -> Self {
        Self {
            ram_budget_bytes,
            page_bytes: HYBRID_PAGE_BYTES,
            zone_bytes: HYBRID_ZONE_BYTES,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HybridStats {
    pub live_payload_bytes: u64,
    pub ram_retained_bytes: u64,
    pub ram_peak_bytes: u64,
    pub over_budget_peak_bytes: u64,
    pub spilled_bytes: u64,
    pub spilled_spools: u64,
    pub page_read_bytes: u64,
    pub pages_in_use: u32,
    pub pages_peak: u32,
    pub zones_released: u32,
}

struct Segment {
    key: SegmentKey,
    capacity: u32,
    used: u32,
    /// Offset of the segment's first byte inside the spool.
    start: u64,
}

struct Spool {
    phase: Phase,
    /// RAM segments; for a spilled spool only its tail (a single page-sized segment).
    segments: Vec<Segment>,
    len: u64,
    pins: u32,
    spilled: bool,
    /// Pages holding the first `paged_len` bytes (all full but the last one of a closed spool).
    pages: Vec<u32>,
    paged_len: u64,
    retained_hint: bool,
    rank_hint: Option<u32>,
    closed_seq: u64,
}

impl Spool {
    fn new() -> Self {
        Self {
            phase: Phase::Open,
            segments: Vec::new(),
            len: 0,
            pins: 0,
            spilled: false,
            pages: Vec::new(),
            paged_len: 0,
            retained_hint: false,
            rank_hint: None,
            closed_seq: 0,
        }
    }
}

struct State {
    spools: HashMap<SpoolId, Spool>,
    pages: PageAllocator,
    page_bytes: u32,
    next_key: u32,
    free_keys: Vec<u32>,
    budget: u64,
    written: u64,
    live_payload: u64,
    peak_payload: u64,
    ram_retained: u64,
    ram_peak: u64,
    over_budget_peak: u64,
    event_seq: u64,
    closed_seq: u64,
    spilled_bytes: u64,
    spilled_spools: u64,
    page_read_bytes: u64,
    /// Whether `SpoolAccounting` reports (the planner's `collect_diagnostics`).
    accounting: bool,
}

impl State {
    fn retain(&mut self, capacity: u32) {
        self.ram_retained += u64::from(capacity);
        self.ram_peak = self.ram_peak.max(self.ram_retained);
        self.over_budget_peak = self
            .over_budget_peak
            .max(self.ram_retained.saturating_sub(self.budget));
    }

    fn take_key(&mut self) -> Result<SegmentKey, ConvertError> {
        if let Some(key) = self.free_keys.pop() {
            return Ok(SegmentKey(key));
        }
        let key = self.next_key;
        self.next_key = key.checked_add(1).ok_or_else(|| {
            ConvertError::Io(io::Error::other("spool segment keys are exhausted"))
        })?;
        Ok(SegmentKey(key))
    }

    fn count_written(&mut self, n: usize) {
        self.written += n as u64;
        self.live_payload += n as u64;
        self.peak_payload = self.peak_payload.max(self.live_payload);
    }

    /// The next spool to spill: closed `retained` spools (largest first), closed spools with a
    /// consume rank (highest first), closed spools with no hint (oldest first), then open spools
    /// of at least one page (largest first). Pinned and spilled spools never qualify.
    fn pick_victim(&self) -> Option<SpoolId> {
        let page = u64::from(self.page_bytes);
        self.spools
            .iter()
            .filter(|(_, s)| s.pins == 0 && !s.spilled && s.len > 0 && !s.segments.is_empty())
            .filter_map(|(id, s)| {
                let key = match s.phase {
                    Phase::Closed if s.retained_hint => (0, u64::MAX - s.len),
                    Phase::Closed if s.rank_hint.is_some() => {
                        (1, u64::MAX - u64::from(s.rank_hint.unwrap_or(0)))
                    }
                    Phase::Closed => (2, s.closed_seq),
                    Phase::Open if s.len >= page => (3, u64::MAX - s.len),
                    _ => return None,
                };
                Some((key, *id))
            })
            .min()
            .map(|(_, id)| id)
    }
}

/// Copies `out.len()` bytes of the spool at `offset` out of its RAM segments.
fn read_ram<R: RamTier>(
    ram: &R,
    spool: &Spool,
    mut offset: u64,
    mut out: &mut [u8],
) -> Result<(), ConvertError> {
    while !out.is_empty() {
        let index = spool
            .segments
            .partition_point(|s| s.start + u64::from(s.used) <= offset);
        let segment = spool.segments.get(index).ok_or_else(|| {
            ConvertError::Io(io::Error::other("spool segments do not cover the range"))
        })?;
        let at = (offset - segment.start) as u32;
        let n = out.len().min((segment.used - at) as usize);
        ram.read(segment.key, at, &mut out[..n])?;
        offset += n as u64;
        out = &mut out[n..];
    }
    Ok(())
}

struct Inner<R, P> {
    state: Mutex<State>,
    ram: R,
    pages: P,
    /// One page of scratch: RAM segments are copied into it in I/O-buffer chunks, then written.
    staging: Mutex<Vec<u8>>,
}

pub struct HybridSpoolStore<R, P> {
    inner: Arc<Inner<R, P>>,
}

impl<R: RamTier + Send + Sync, P: PageTier + Send + Sync> HybridSpoolStore<R, P> {
    pub fn new(
        ram: R,
        pages: P,
        config: HybridConfig,
        diagnostics: bool,
    ) -> Result<Self, ConvertError> {
        let allocator =
            PageAllocator::new(pages.zone_count(), config.zone_bytes, config.page_bytes)?;
        Ok(Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    spools: HashMap::new(),
                    pages: allocator,
                    page_bytes: config.page_bytes,
                    next_key: 0,
                    free_keys: Vec::new(),
                    budget: config.ram_budget_bytes,
                    written: 0,
                    live_payload: 0,
                    peak_payload: 0,
                    ram_retained: 0,
                    ram_peak: 0,
                    over_budget_peak: 0,
                    event_seq: 0,
                    closed_seq: 0,
                    spilled_bytes: 0,
                    spilled_spools: 0,
                    page_read_bytes: 0,
                    accounting: diagnostics,
                }),
                ram,
                pages,
                staging: Mutex::new(vec![0; config.page_bytes as usize]),
            }),
        })
    }

    pub fn stats(&self) -> HybridStats {
        let state = lock(&self.inner.state);
        HybridStats {
            live_payload_bytes: state.live_payload,
            ram_retained_bytes: state.ram_retained,
            ram_peak_bytes: state.ram_peak,
            over_budget_peak_bytes: state.over_budget_peak,
            pages_in_use: state.pages.in_use(),
            pages_peak: state.pages.peak(),
            zones_released: state.pages.zones_released(),
            spilled_bytes: state.spilled_bytes,
            spilled_spools: state.spilled_spools,
            page_read_bytes: state.page_read_bytes,
        }
    }

    /// Spools created and not yet deleted.
    pub fn live_ids(&self) -> usize {
        let state = lock(&self.inner.state);
        state
            .spools
            .values()
            .filter(|spool| spool.phase != Phase::Deleted)
            .count()
    }

    /// RAM segments currently held by every spool.
    pub fn segment_count(&self) -> usize {
        let state = lock(&self.inner.state);
        state
            .spools
            .values()
            .map(|spool| spool.segments.len())
            .sum()
    }

    /// Capacities of the RAM segments of `id`, in order.
    pub fn segment_capacities(&self, id: SpoolId) -> Vec<u32> {
        let state = lock(&self.inner.state);
        state
            .spools
            .get(&id)
            .map_or_default(|spool| spool.segments.iter().map(|s| s.capacity).collect())
    }
}

fn alloc_error(capacity: u32, error: &ConvertError) -> ConvertError {
    ConvertError::Io(io::Error::new(
        io::ErrorKind::OutOfMemory,
        format!("could not allocate a {capacity}-byte spool segment: {error}"),
    ))
}

impl<R: RamTier, P: PageTier> Inner<R, P> {
    /// Spills victims until the retained RAM fits the budget or none is left. Without zones
    /// (RAM-only hosts such as Chrome `file://`) nothing spills and the budget stays soft.
    fn spill_over_budget(&self, state: &mut State) -> Result<(), ConvertError> {
        if self.pages.zone_count() == 0 {
            return Ok(());
        }
        while state.ram_retained > state.budget {
            let Some(id) = state.pick_victim() else {
                break;
            };
            self.spill_spool(state, id)?;
        }
        Ok(())
    }

    /// Frees `page`; releases its zone when that was the last live page.
    fn free_page(&self, allocator: &mut PageAllocator, page: u32) -> Result<(), ConvertError> {
        allocator
            .free(page)
            .map_or(Ok(()), |zone| self.pages.release(zone))
    }

    /// Copies `n` bytes of the spool at `offset` through `staging` into a freshly allocated page.
    fn write_page(
        &self,
        spools: &HashMap<SpoolId, Spool>,
        allocator: &mut PageAllocator,
        id: SpoolId,
        offset: u64,
        staging: &mut [u8],
        n: usize,
    ) -> Result<u32, ConvertError> {
        let spool = &spools[&id];
        for (i, chunk) in staging[..n].chunks_mut(SPOOL_IO_BUFFER_BYTES).enumerate() {
            let at = offset + (i * SPOOL_IO_BUFFER_BYTES) as u64;
            read_ram(&self.ram, spool, at, chunk)?;
        }
        let page = allocator.alloc()?;
        let (zone, at) = allocator.locate(page);
        match self.pages.write(zone, at, &staging[..n]) {
            Ok(written) if written == n => Ok(page),
            Ok(written) => {
                let _ = self.free_page(allocator, page);
                Err(storage_full(&format!("spill zone {zone}"), written, n))
            }
            Err(error) => {
                let _ = self.free_page(allocator, page);
                Err(error)
            }
        }
    }

    /// Writes the first `n` bytes of the RAM tail of a spilled spool as its next page.
    fn push_tail_page(&self, state: &mut State, id: SpoolId, n: usize) -> Result<(), ConvertError> {
        let mut staging = lock(&self.staging);
        let offset = state.spools[&id].paged_len;
        let page = self.write_page(&state.spools, &mut state.pages, id, offset, &mut staging, n)?;
        let spool = state.spools.get_mut(&id).expect("spool exists");
        spool.pages.push(page);
        spool.paged_len += n as u64;
        state.spilled_bytes += n as u64;
        Ok(())
    }

    /// Allocates a page-sized tail holding the last `remainder` bytes of `id`.
    fn make_tail(
        &self,
        state: &mut State,
        id: SpoolId,
        start: u64,
        remainder: u64,
        staging: &mut [u8],
    ) -> Result<Segment, ConvertError> {
        let capacity = state.page_bytes;
        let key = state.take_key()?;
        if let Err(error) = self.ram.alloc(key, capacity) {
            state.free_keys.push(key.0);
            return Err(alloc_error(capacity, &error));
        }
        state.retain(capacity);
        let spool = &state.spools[&id];
        let mut copied = 0;
        let result = (|| {
            while copied < remainder {
                let n = (remainder - copied).min(SPOOL_IO_BUFFER_BYTES as u64) as usize;
                read_ram(&self.ram, spool, start + copied, &mut staging[..n])?;
                self.ram.write(key, copied as u32, &staging[..n])?;
                copied += n as u64;
            }
            Ok(())
        })();
        if let Err(error) = result {
            state.ram_retained -= u64::from(capacity);
            state.free_keys.push(key.0);
            let _ = self.ram.free(key);
            return Err(error);
        }
        Ok(Segment {
            key,
            capacity,
            used: remainder as u32,
            start,
        })
    }

    /// Moves a whole spool to pages. An open spool keeps its sub-page remainder in a RAM tail.
    fn spill_spool(&self, state: &mut State, id: SpoolId) -> Result<(), ConvertError> {
        let mut staging = lock(&self.staging);
        let page_bytes = u64::from(state.page_bytes);
        let spool = &state.spools[&id];
        let (len, open) = (spool.len, spool.phase == Phase::Open);
        let page_count = if open {
            len / page_bytes
        } else {
            len.div_ceil(page_bytes)
        };
        let paged_len = if open { page_count * page_bytes } else { len };
        let mut pages = Vec::new();
        let mut result = Ok(());
        for i in 0..page_count {
            let offset = i * page_bytes;
            let n = (len - offset).min(page_bytes) as usize;
            match self.write_page(&state.spools, &mut state.pages, id, offset, &mut staging, n) {
                Ok(page) => pages.push(page),
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        let mut tail = None;
        if result.is_ok() && len > paged_len {
            match self.make_tail(state, id, paged_len, len - paged_len, &mut staging) {
                Ok(segment) => tail = Some(segment),
                Err(error) => result = Err(error),
            }
        }
        if let Err(error) = result {
            for page in pages {
                let _ = self.free_page(&mut state.pages, page);
            }
            return Err(error);
        }
        let spool = state.spools.get_mut(&id).expect("spool exists");
        let old = std::mem::take(&mut spool.segments);
        spool.segments.extend(tail);
        spool.pages = pages;
        spool.paged_len = paged_len;
        spool.spilled = true;
        state.spilled_bytes += paged_len;
        state.spilled_spools += 1;
        self.free_segments(state, old)
    }

    /// Frees RAM segments already detached from their spool; reports the first failure.
    fn free_segments(&self, state: &mut State, segments: Vec<Segment>) -> Result<(), ConvertError> {
        let mut first_error = None;
        for segment in segments {
            state.ram_retained -= u64::from(segment.capacity);
            state.free_keys.push(segment.key.0);
            if let Err(error) = self.ram.free(segment.key) {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Appends to an open spool that is already spilled: bytes go to the one-page RAM tail.
    fn append_tail(
        &self,
        state: &mut State,
        id: SpoolId,
        rest: &[u8],
    ) -> Result<usize, ConvertError> {
        let capacity = state.page_bytes;
        if state.spools[&id].segments.is_empty() {
            let start = state.spools[&id].paged_len;
            let key = state.take_key()?;
            if let Err(error) = self.ram.alloc(key, capacity) {
                state.free_keys.push(key.0);
                return Err(alloc_error(capacity, &error));
            }
            state.retain(capacity);
            state
                .spools
                .get_mut(&id)
                .expect("spool exists")
                .segments
                .push(Segment {
                    key,
                    capacity,
                    used: 0,
                    start,
                });
            self.spill_over_budget(state)?;
        }
        let spool = state.spools.get_mut(&id).expect("spool exists");
        let tail = spool
            .segments
            .last_mut()
            .expect("the tail was just ensured");
        let n = ((tail.capacity - tail.used) as usize).min(rest.len());
        self.ram.write(tail.key, tail.used, &rest[..n])?;
        tail.used += n as u32;
        spool.len += n as u64;
        let full = tail.used == tail.capacity;
        state.count_written(n);
        if full {
            self.push_tail_page(state, id, capacity as usize)?;
            let spool = state.spools.get_mut(&id).expect("spool exists");
            let tail = spool.segments.last_mut().expect("the tail exists");
            tail.used = 0;
            tail.start = spool.paged_len;
        }
        Ok(n)
    }

    /// Closes a spilled spool: the partial tail becomes the last page and the tail is freed.
    fn close_spilled(&self, state: &mut State, id: SpoolId) -> Result<(), ConvertError> {
        let used = state.spools[&id].segments.last().map_or(0, |s| s.used);
        if used > 0 {
            self.push_tail_page(state, id, used as usize)?;
        }
        let tail = std::mem::take(&mut state.spools.get_mut(&id).expect("spool exists").segments);
        self.free_segments(state, tail)
    }
}

impl<R: RamTier + Send + Sync, P: PageTier + Send + Sync> SpoolStore for HybridSpoolStore<R, P> {
    type Reader = HybridReader<R, P>;

    fn create(&self, id: SpoolId, _record_bytes: usize) -> Result<(), ConvertError> {
        let mut state = lock(&self.inner.state);
        if state.spools.contains_key(&id) {
            return Err(lifecycle_error(id, "create", "id was already used"));
        }
        state.spools.insert(id, Spool::new());
        Ok(())
    }

    fn append(&self, id: SpoolId, bytes: &[u8]) -> Result<(), ConvertError> {
        let mut guard = lock(&self.inner.state);
        let state = &mut *guard;
        entry_in(&mut state.spools, id, "append", Phase::Open, |s| s.phase)?;
        let mut rest = bytes;
        while !rest.is_empty() {
            let spool = &state.spools[&id];
            if spool.spilled {
                let n = self.inner.append_tail(state, id, rest)?;
                rest = &rest[n..];
                continue;
            }
            if spool.segments.last().is_none_or(|s| s.used == s.capacity) {
                let capacity = spool.segments.last().map_or(SEGMENT_MIN_BYTES, |s| {
                    s.capacity.saturating_mul(2).min(SEGMENT_MAX_BYTES)
                });
                let start = spool.len;
                let key = state.take_key()?;
                if let Err(error) = self.inner.ram.alloc(key, capacity) {
                    state.free_keys.push(key.0);
                    return Err(alloc_error(capacity, &error));
                }
                state.retain(capacity);
                state
                    .spools
                    .get_mut(&id)
                    .expect("spool exists")
                    .segments
                    .push(Segment {
                        key,
                        capacity,
                        used: 0,
                        start,
                    });
                // The spool itself may be the victim, so re-read its state.
                self.inner.spill_over_budget(state)?;
                continue;
            }
            let spool = state.spools.get_mut(&id).expect("spool exists");
            let segment = spool.segments.last_mut().expect("a segment exists");
            let n = ((segment.capacity - segment.used) as usize).min(rest.len());
            self.inner
                .ram
                .write(segment.key, segment.used, &rest[..n])?;
            segment.used += n as u32;
            spool.len += n as u64;
            state.count_written(n);
            rest = &rest[n..];
        }
        Ok(())
    }

    fn close(&self, id: SpoolId) -> Result<(), ConvertError> {
        let mut guard = lock(&self.inner.state);
        let state = &mut *guard;
        let spool = entry_in(&mut state.spools, id, "close", Phase::Open, |s| s.phase)?;
        spool.phase = Phase::Closed;
        state.closed_seq += 1;
        spool.closed_seq = state.closed_seq;
        if spool.spilled {
            return self.inner.close_spilled(state, id);
        }
        if let Some(segment) = spool.segments.last_mut() {
            let trimmed = segment.used.div_ceil(SEGMENT_MIN_BYTES) * SEGMENT_MIN_BYTES;
            if trimmed < segment.capacity {
                self.inner.ram.shrink(segment.key, trimmed)?;
                state.ram_retained -= u64::from(segment.capacity - trimmed);
                segment.capacity = trimmed;
            }
        }
        // The closed spool is now a candidate, which matters when it was the only one.
        self.inner.spill_over_budget(state)
    }

    fn len(&self, id: SpoolId) -> Result<u64, ConvertError> {
        let mut state = lock(&self.inner.state);
        Ok(entry_in(&mut state.spools, id, "len", Phase::Closed, |s| s.phase)?.len)
    }

    fn reader(&self, id: SpoolId, extent: SpoolExtent) -> Result<Self::Reader, ConvertError> {
        let mut state = lock(&self.inner.state);
        let spool = entry_in(&mut state.spools, id, "read", Phase::Closed, |s| s.phase)?;
        let end = extent
            .offset
            .checked_add(extent.len)
            .filter(|end| *end <= spool.len)
            .ok_or_else(|| lifecycle_error(id, "read", "extent is out of range"))?;
        spool.pins += 1;
        Ok(HybridReader {
            inner: Arc::clone(&self.inner),
            id,
            position: extent.offset,
            end,
        })
    }

    fn delete(&self, id: SpoolId) -> Result<(), ConvertError> {
        let mut guard = lock(&self.inner.state);
        let state = &mut *guard;
        let spool = entry_in(&mut state.spools, id, "delete", Phase::Closed, |s| s.phase)?;
        if spool.pins > 0 {
            return Err(lifecycle_error(id, "delete", "spool has a live reader"));
        }
        spool.phase = Phase::Deleted;
        let segments = std::mem::take(&mut spool.segments);
        let pages = std::mem::take(&mut spool.pages);
        let len = std::mem::take(&mut spool.len);
        state.live_payload -= len;
        let mut first_error = None;
        for page in pages {
            if let Err(error) = self.inner.free_page(&mut state.pages, page) {
                first_error.get_or_insert(error);
            }
        }
        if let Err(error) = self.inner.free_segments(state, segments) {
            first_error.get_or_insert(error);
        }
        first_error.map_or(Ok(()), Err)
    }

    fn hint_retained(&self, id: SpoolId) {
        if let Some(spool) = lock(&self.inner.state).spools.get_mut(&id) {
            spool.retained_hint = true;
        }
    }

    fn hint_consume_rank(&self, id: SpoolId, rank: u32) {
        if let Some(spool) = lock(&self.inner.state).spools.get_mut(&id) {
            spool.rank_hint = Some(rank);
        }
    }
}

impl<R, P> SpoolAccounting for HybridSpoolStore<R, P> {
    fn next_event_seq(&self) -> Option<u64> {
        let mut state = lock(&self.inner.state);
        let accounting = state.accounting;
        let seq = state.event_seq;
        state.event_seq += 1;
        accounting.then_some(seq)
    }

    fn ledger_totals(&self) -> Option<LedgerTotals> {
        let state = lock(&self.inner.state);
        state.accounting.then_some(LedgerTotals {
            written: state.written,
            peak_live: state.peak_payload,
            physical_written: state.written,
            physical_peak_live: state.peak_payload,
        })
    }
}

/// Reads an extent of a closed spool. It pins the spool until dropped.
pub struct HybridReader<R, P> {
    inner: Arc<Inner<R, P>>,
    id: SpoolId,
    position: u64,
    end: u64,
}

impl<R: RamTier, P: PageTier> Read for HybridReader<R, P> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = self.end - self.position;
        if buf.is_empty() || remaining == 0 {
            return Ok(0);
        }
        let mut guard = lock(&self.inner.state);
        let state = &mut *guard;
        let spool = state
            .spools
            .get(&self.id)
            .ok_or_else(|| io::Error::other("pinned spool vanished"))?;
        let limit = buf
            .len()
            .min(SPOOL_IO_BUFFER_BYTES)
            .min(usize::try_from(remaining).unwrap_or(usize::MAX));
        let into_io = |error: ConvertError| match error {
            ConvertError::Io(error) => error,
            other => io::Error::other(other.to_string()),
        };
        if self.position < spool.paged_len {
            let page_bytes = u64::from(state.page_bytes);
            let index = self.position / page_bytes;
            let page_end = ((index + 1) * page_bytes).min(spool.paged_len);
            let n = limit.min(usize::try_from(page_end - self.position).unwrap_or(usize::MAX));
            let page = *spool
                .pages
                .get(index as usize)
                .ok_or_else(|| io::Error::other("spool pages do not cover the extent"))?;
            let (zone, base) = state.pages.locate(page);
            self.inner
                .pages
                .read(zone, base + self.position % page_bytes, &mut buf[..n])
                .map_err(into_io)?;
            state.page_read_bytes += n as u64;
            self.position += n as u64;
            return Ok(n);
        }
        let index = spool
            .segments
            .partition_point(|s| s.start + u64::from(s.used) <= self.position);
        let segment = spool
            .segments
            .get(index)
            .ok_or_else(|| io::Error::other("spool segments do not cover the extent"))?;
        let at = (self.position - segment.start) as u32;
        let n = limit.min((segment.used - at) as usize);
        self.inner
            .ram
            .read(segment.key, at, &mut buf[..n])
            .map_err(into_io)?;
        self.position += n as u64;
        Ok(n)
    }
}

impl<R, P> Drop for HybridReader<R, P> {
    fn drop(&mut self) {
        let mut state = lock(&self.inner.state);
        if let Some(spool) = state.spools.get_mut(&self.id) {
            spool.pins -= 1;
        }
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
