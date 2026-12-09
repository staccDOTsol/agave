//! Compact open-addressed hash table for `u32` row offsets.
//!
//! Stores `[u32; cap]` followed by `[u8; cap]` (5 bytes per bucket) in a single
//! contiguous allocation aligned to jemalloc's large size classes above 640 KiB,
//! eliminating power-of-2 doubling slack while keeping 8-way SWAR tag probing.
use std::alloc::{Layout, alloc_zeroed, dealloc, handle_alloc_error};

const GROUP: usize = 8;
const EMPTY: u8 = 0;
const TOMBSTONE: u8 = 1;
const MIN_CAP: usize = 16;
const POW2_LIMIT: usize = 131_072; // 131,072 * 5 = 640 KiB

#[inline]
fn max_load(cap: usize) -> usize {
    cap - cap / 8
}

#[inline]
fn hash_tag(hash: u64) -> u8 {
    // Use the low byte so tag entropy is independent of Lemire fastrange, which
    // depends on the high bits of the 64-bit hash.
    let b = hash as u8;
    if b < 2 { b | 2 } else { b }
}

#[inline]
fn start_group(hash: u64, num_groups: usize) -> usize {
    debug_assert!(num_groups > 0);
    (((hash as u128) * (num_groups as u128)) >> 64) as usize
}

#[inline]
fn has_zero_byte(x: u64) -> u64 {
    // Exact branchless zero-byte detector: sets bit 7 (0x80) of each zero lane
    // and 0x00 in every non-zero lane, with no cross-lane carry or borrow.
    !(((x & 0x7f7f_7f7f_7f7f_7f7f).wrapping_add(0x7f7f_7f7f_7f7f_7f7f))
        | x
        | 0x7f7f_7f7f_7f7f_7f7f)
}

#[inline]
fn match_byte(word: u64, byte: u8) -> u64 {
    has_zero_byte(word ^ u64::from_le_bytes([byte; 8]))
}

#[inline]
fn match_free(word: u64) -> u64 {
    // EMPTY (0x00) and TOMBSTONE (0x01) are the only tags with bits 1..=7 clear.
    has_zero_byte(word & 0xfefe_fefe_fefe_fefe)
}

#[inline]
fn read_group(tags: &[u8], group: usize) -> u64 {
    let base = group * GROUP;
    u64::from_le_bytes(tags[base..base + GROUP].try_into().unwrap())
}

fn jemalloc_large_class(min_bytes: usize) -> usize {
    if min_bytes.is_power_of_two() {
        return min_bytes;
    }
    let next_pow2 = min_bytes
        .checked_next_power_of_two()
        .expect("dense table size overflow");
    let base = next_pow2 >> 1;
    let step = (base >> 2).max(1);
    min_bytes.next_multiple_of(step)
}

pub(super) fn cap_for_entries(min_entries: usize) -> usize {
    if min_entries == 0 {
        return 0;
    }
    let min_buckets = min_entries
        .checked_mul(8)
        .expect("dense table entries overflow")
        .div_ceil(7)
        .max(MIN_CAP);
    if min_buckets <= POW2_LIMIT {
        return min_buckets.next_power_of_two();
    }
    // Above 640 KiB, step along jemalloc's large size classes ((4 + k) << s,
    // +14%..25% increments) instead of power-of-2 doubling so each bin uses
    // nearly 100% of its allocated slab without doubling from 5 GiB to 10 GiB.
    let min_bytes = min_buckets
        .checked_mul(5)
        .expect("dense table byte size overflow");
    let mut class = jemalloc_large_class(min_bytes);
    loop {
        let cap = (class / 5) & !63;
        if max_load(cap) >= min_entries {
            return cap;
        }
        class = jemalloc_large_class(class.checked_add(1).expect("dense table class overflow"));
    }
}

fn table_layout(cap: usize) -> Layout {
    debug_assert!(cap >= MIN_CAP && cap.is_multiple_of(MIN_CAP));
    let bytes = cap.checked_mul(5).expect("dense table layout overflow");
    Layout::from_size_align(bytes, 8).expect("valid dense table layout")
}

pub(super) struct DenseU32Table {
    // Single allocation: `[u32; cap]` at offset 0 followed by `[u8; cap]` at
    // offset `4 * cap`. Because `cap` is a multiple of 16, `4 * cap` is a
    // multiple of 64, aligning every 8-byte SWAR tag group. Null when cap == 0.
    ptr: *mut u8,
    cap: usize,
    len: usize,
    tombstones: usize,
}

// SAFETY: DenseU32Table uniquely owns its heap buffer of plain u32/u8 values.
unsafe impl Send for DenseU32Table {}
unsafe impl Sync for DenseU32Table {}

impl Drop for DenseU32Table {
    fn drop(&mut self) {
        if self.cap != 0 {
            // SAFETY: `self.ptr` was allocated with `table_layout(self.cap)`.
            unsafe { dealloc(self.ptr, table_layout(self.cap)) };
        }
    }
}

impl DenseU32Table {
    pub(super) const fn new() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
            cap: 0,
            len: 0,
            tombstones: 0,
        }
    }

    pub(super) fn with_capacity(min_entries: usize) -> Self {
        Self::with_bucket_cap(cap_for_entries(min_entries))
    }

    pub(super) fn with_bucket_cap(cap: usize) -> Self {
        if cap == 0 {
            return Self::new();
        }
        let layout = table_layout(cap);
        // SAFETY: `layout.size() > 0`. Zeroed memory initializes every tag byte
        // to `EMPTY` (0) without touching untouched OS pages unnecessarily.
        let ptr = unsafe { alloc_zeroed(layout) };
        if ptr.is_null() {
            handle_alloc_error(layout);
        }
        Self {
            ptr,
            cap,
            len: 0,
            tombstones: 0,
        }
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub(super) fn capacity(&self) -> usize {
        max_load(self.cap)
    }

    #[cfg(test)]
    #[inline]
    pub(super) fn num_buckets(&self) -> usize {
        self.cap
    }

    #[inline]
    pub(super) fn allocation_size(&self) -> usize {
        self.cap * 5
    }

    #[inline]
    fn needs_rehash(&self) -> bool {
        self.len + self.tombstones >= max_load(self.cap)
    }

    #[inline]
    pub(super) fn needs_file_rebuild(&self) -> bool {
        self.cap >= MIN_CAP && self.needs_rehash()
    }

    pub(super) fn target_cap_for_rehash(&self) -> usize {
        if self.cap == 0 {
            return MIN_CAP;
        }
        if self.len < max_load(self.cap) && self.len.saturating_mul(4) < self.cap.saturating_mul(3)
        {
            return self.cap;
        }
        cap_for_entries(max_load(self.cap) + 1)
    }

    #[inline]
    fn slots(&self) -> &[u32] {
        if self.cap == 0 {
            return &[];
        }
        // SAFETY: `ptr` is valid for `5 * cap` bytes, 8-byte aligned.
        unsafe { std::slice::from_raw_parts(self.ptr as *const u32, self.cap) }
    }

    #[inline]
    fn tags(&self) -> &[u8] {
        if self.cap == 0 {
            return &[];
        }
        // SAFETY: `ptr.add(4 * cap)` is valid for `cap` bytes.
        unsafe { std::slice::from_raw_parts(self.ptr.add(self.cap * 4), self.cap) }
    }

    #[inline]
    fn slots_and_tags_mut(&mut self) -> (&mut [u32], &mut [u8]) {
        if self.cap == 0 {
            return (&mut [], &mut []);
        }
        // SAFETY: `[0..4*cap)` and `[4*cap..5*cap)` are strictly disjoint.
        unsafe {
            let slots = std::slice::from_raw_parts_mut(self.ptr as *mut u32, self.cap);
            let tags = std::slice::from_raw_parts_mut(self.ptr.add(self.cap * 4), self.cap);
            (slots, tags)
        }
    }

    pub(super) fn find(&self, hash: u64, mut eq: impl FnMut(&u32) -> bool) -> Option<&u32> {
        if self.len == 0 {
            return None;
        }
        let num_groups = self.cap / GROUP;
        let mut group = start_group(hash, num_groups);
        let tag = hash_tag(hash);
        let slots = self.slots();
        let tags = self.tags();
        loop {
            let word = read_group(tags, group);
            let mut matches = match_byte(word, tag);
            let base = group * GROUP;
            while matches != 0 {
                let lane = (matches.trailing_zeros() >> 3) as usize;
                matches &= matches - 1;
                let idx = base + lane;
                if eq(&slots[idx]) {
                    return Some(&slots[idx]);
                }
            }
            if has_zero_byte(word) != 0 {
                return None;
            }
            group += 1;
            if group == num_groups {
                group = 0;
            }
        }
    }

    pub(super) fn find_mut(
        &mut self,
        hash: u64,
        mut eq: impl FnMut(&u32) -> bool,
    ) -> Option<&mut u32> {
        if self.len == 0 {
            return None;
        }
        let num_groups = self.cap / GROUP;
        let mut group = start_group(hash, num_groups);
        let tag = hash_tag(hash);
        let (slots, tags) = self.slots_and_tags_mut();
        let found = 'probe: loop {
            let word = read_group(tags, group);
            let mut matches = match_byte(word, tag);
            let base = group * GROUP;
            while matches != 0 {
                let lane = (matches.trailing_zeros() >> 3) as usize;
                matches &= matches - 1;
                let idx = base + lane;
                if eq(&slots[idx]) {
                    break 'probe Some(idx);
                }
            }
            if has_zero_byte(word) != 0 {
                break 'probe None;
            }
            group += 1;
            if group == num_groups {
                group = 0;
            }
        };
        found.map(|idx| &mut slots[idx])
    }

    pub(super) fn insert_without_rehash(&mut self, hash: u64, value: u32) {
        debug_assert!(self.cap >= MIN_CAP && !self.needs_rehash());
        let num_groups = self.cap / GROUP;
        let mut group = start_group(hash, num_groups);
        let tag = hash_tag(hash);
        let (slots, tags) = self.slots_and_tags_mut();
        loop {
            let word = read_group(tags, group);
            let free = match_free(word);
            if free != 0 {
                let lane = (free.trailing_zeros() >> 3) as usize;
                let idx = group * GROUP + lane;
                let was_tombstone = tags[idx] == TOMBSTONE;
                tags[idx] = tag;
                slots[idx] = value;
                self.len += 1;
                if was_tombstone {
                    self.tombstones -= 1;
                }
                return;
            }
            group += 1;
            if group == num_groups {
                group = 0;
            }
        }
    }

    pub(super) fn insert_unique(&mut self, hash: u64, value: u32, mut rehash: impl FnMut(&u32) -> u64) {
        if self.needs_rehash() {
            let target = self.target_cap_for_rehash();
            let mut new = Self::with_bucket_cap(target);
            for &slot in self.iter() {
                new.insert_without_rehash(rehash(&slot), slot);
            }
            *self = new;
        }
        self.insert_without_rehash(hash, value);
    }

    pub(super) fn remove(&mut self, hash: u64, mut eq: impl FnMut(&u32) -> bool) -> Option<u32> {
        if self.len == 0 {
            return None;
        }
        let num_groups = self.cap / GROUP;
        let mut group = start_group(hash, num_groups);
        let tag = hash_tag(hash);
        let (slots, tags) = self.slots_and_tags_mut();
        loop {
            let word = read_group(tags, group);
            let mut matches = match_byte(word, tag);
            let base = group * GROUP;
            while matches != 0 {
                let lane = (matches.trailing_zeros() >> 3) as usize;
                matches &= matches - 1;
                let idx = base + lane;
                if eq(&slots[idx]) {
                    let value = slots[idx];
                    if has_zero_byte(word) != 0 {
                        tags[idx] = EMPTY;
                    } else {
                        tags[idx] = TOMBSTONE;
                        self.tombstones += 1;
                    }
                    self.len -= 1;
                    return Some(value);
                }
            }
            if has_zero_byte(word) != 0 {
                return None;
            }
            group += 1;
            if group == num_groups {
                group = 0;
            }
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &u32> {
        self.tags()
            .iter()
            .zip(self.slots().iter())
            .filter_map(|(&tag, slot)| (tag >= 2).then_some(slot))
    }

    pub(super) fn shrink_to_fit(&mut self, mut rehash: impl FnMut(&u32) -> u64) {
        let target = cap_for_entries(self.len);
        if target >= self.cap {
            return;
        }
        if target == 0 {
            *self = Self::new();
            return;
        }
        let mut new = Self::with_bucket_cap(target);
        for &slot in self.iter() {
            new.insert_without_rehash(rehash(&slot), slot);
        }
        *self = new;
    }
}
