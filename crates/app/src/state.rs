use std::collections::{HashMap, VecDeque};
use std::num::NonZeroU32;
use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use shear_domain::{
    FrameIndex, MediaIndex, RequestedRange, SafeCutRange, StreamIndex, ThumbKey, resolve_safe_cut,
};
use smallvec::SmallVec;

use crate::crop::CropEdit;

pub const MAX_ZOOM_THUMB_TILES: usize = 256;
pub const MAX_TIMECODE_LEN: usize = 16;
pub const MAX_SIZE_LIMIT_MB: u32 = 9_999;

/// The row of the export sheet that a [`FieldEditor`] types into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetField {
    SizeLimit,
    Crop,
}

impl SheetField {
    const fn max_len(self) -> usize {
        match self {
            Self::SizeLimit => 6,
            Self::Crop => 11,
        }
    }
}

/// Inline text editor for a custom value in the export sheet.
/// Bad input is refused explicitly instead of silently stripping chars.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldEditor {
    pub field: SheetField,
    pub text: String,
    pub previous: Option<String>,
    pub anchor: usize,
    pub caret: usize,
}

impl FieldEditor {
    #[must_use]
    pub fn open(field: SheetField, current: Option<String>) -> Self {
        let text = current.clone().unwrap_or_default();
        let len = text.chars().count();
        Self {
            field,
            text,
            previous: current,
            anchor: 0,
            caret: len,
        }
    }

    #[must_use]
    pub fn len_chars(&self) -> usize {
        self.text.chars().count()
    }

    #[must_use]
    pub fn selected_range(&self) -> Option<(usize, usize)> {
        let len = self.len_chars();
        let a = self.anchor.min(len);
        let c = self.caret.min(len);
        (a != c).then(|| (a.min(c), a.max(c)))
    }

    pub fn set_caret(&mut self, idx: usize, extend: bool) {
        let clamped = idx.min(self.len_chars());
        self.caret = clamped;
        if !extend {
            self.anchor = clamped;
        }
    }

    pub fn delete_selection(&mut self) -> bool {
        if let Some((lo, hi)) = self.selected_range() {
            let start = char_to_byte_index(&self.text, lo);
            let end = char_to_byte_index(&self.text, hi);
            self.text.replace_range(start..end, "");
            self.anchor = lo;
            self.caret = lo;
            true
        } else {
            false
        }
    }

    pub fn insert_char(&mut self, c: char) -> bool {
        if c.is_control() || c.is_whitespace() {
            return false;
        }
        let del_count = self.selected_range().map_or(0, |(lo, hi)| hi - lo);
        let remaining = self.len_chars().saturating_sub(del_count);
        if remaining >= self.field.max_len() {
            return false;
        }
        self.delete_selection();
        let clamped = self.caret.min(self.len_chars());
        let byte_idx = char_to_byte_index(&self.text, clamped);
        self.text.insert(byte_idx, c);
        self.anchor = clamped + 1;
        self.caret = clamped + 1;
        true
    }

    pub fn insert_str(&mut self, s: &str) -> bool {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return false;
        }
        let del_count = self.selected_range().map_or(0, |(lo, hi)| hi - lo);
        let remaining = self.len_chars().saturating_sub(del_count);
        let room = self.field.max_len().saturating_sub(remaining);
        if room == 0 {
            return false;
        }
        let chunk: String = trimmed
            .chars()
            .filter(|c| !c.is_control() && !c.is_whitespace())
            .take(room)
            .collect();
        if chunk.is_empty() {
            return false;
        }
        let added = chunk.chars().count();
        self.delete_selection();
        let clamped = self.caret.min(self.len_chars());
        let byte_idx = char_to_byte_index(&self.text, clamped);
        self.text.insert_str(byte_idx, &chunk);
        self.anchor = clamped + added;
        self.caret = clamped + added;
        true
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        let clamped = self.caret.min(self.len_chars());
        if clamped > 0 {
            let start = char_to_byte_index(&self.text, clamped - 1);
            let end = char_to_byte_index(&self.text, clamped);
            self.text.replace_range(start..end, "");
            self.anchor = clamped - 1;
            self.caret = clamped - 1;
        }
    }

    pub fn delete(&mut self) {
        if self.delete_selection() {
            return;
        }
        let len = self.len_chars();
        let clamped = self.caret.min(len);
        if clamped < len {
            let start = char_to_byte_index(&self.text, clamped);
            let end = char_to_byte_index(&self.text, clamped + 1);
            self.text.replace_range(start..end, "");
            self.anchor = clamped;
            self.caret = clamped;
        }
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && let Some((lo, _)) = self.selected_range() {
            self.anchor = lo;
            self.caret = lo;
            return;
        }
        let next = self.caret.min(self.len_chars()).saturating_sub(1);
        self.set_caret(next, extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        let len = self.len_chars();
        if !extend && let Some((_, hi)) = self.selected_range() {
            self.anchor = hi;
            self.caret = hi;
            return;
        }
        let next = (self.caret.min(len) + 1).min(len);
        self.set_caret(next, extend);
    }

    pub fn move_home(&mut self, extend: bool) {
        self.set_caret(0, extend);
    }

    pub fn move_end(&mut self, extend: bool) {
        let len = self.len_chars();
        self.set_caret(len, extend);
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.len_chars();
    }

    #[must_use]
    pub fn split_parts(&self) -> (&str, &str, &str) {
        if let Some((lo, hi)) = self.selected_range() {
            let b_lo = char_to_byte_index(&self.text, lo);
            let b_hi = char_to_byte_index(&self.text, hi);
            (
                &self.text[..b_lo],
                &self.text[b_lo..b_hi],
                &self.text[b_hi..],
            )
        } else {
            let b = char_to_byte_index(&self.text, self.caret.min(self.len_chars()));
            (&self.text[..b], "", &self.text[b..])
        }
    }

    pub fn parse_mb(&self) -> Result<NonZeroU32, &'static str> {
        let s = self.text.trim();
        if s.is_empty() {
            return Err("Enter whole MB (1–9999)");
        }
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Enter whole MB only (no decimals)");
        }
        let val = s.parse::<u32>().map_err(|_| "Enter 1–9999 MB")?;
        if val == 0 || val > MAX_SIZE_LIMIT_MB {
            return Err("Enter 1–9999 MB");
        }
        NonZeroU32::new(val).ok_or("Enter 1–9999 MB")
    }
}

#[must_use]
pub const fn is_valid_timecode_char(c: char) -> bool {
    c.is_ascii_digit() || matches!(c, ':' | '.' | 'f' | 'F' | 's' | 'S' | 'm' | 'M')
}

fn char_to_byte_index(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map_or(text.len(), |(byte_idx, _)| byte_idx)
}

/// Maps a local pointer X coordinate to the closest character boundary index using precomputed
/// boundary X positions (`0..=char_count`, in ascending pixel order).
#[must_use]
pub fn nearest_boundary_index(local_x: f32, boundary_xs: &[f32]) -> usize {
    if boundary_xs.is_empty() || !local_x.is_finite() {
        return 0;
    }
    let mut best_idx = 0usize;
    let mut best_dist = (boundary_xs[0] - local_x).abs();
    for (idx, &bx) in boundary_xs.iter().enumerate().skip(1) {
        let dist = (bx - local_x).abs();
        if dist < best_dist {
            best_dist = dist;
            best_idx = idx;
        }
    }
    best_idx
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimecodeEditor {
    pub text: String,
    pub initial_text: String,
    pub anchor: usize,
    pub caret: usize,
}

impl TimecodeEditor {
    #[must_use]
    pub fn open(initial: String) -> Self {
        let text: String = initial.chars().take(MAX_TIMECODE_LEN).collect();
        let len = text.chars().count();
        Self {
            initial_text: text.clone(),
            text,
            anchor: 0,
            caret: len,
        }
    }

    #[must_use]
    pub fn is_unchanged(&self) -> bool {
        self.text.trim() == self.initial_text.trim()
    }

    #[must_use]
    pub fn len_chars(&self) -> usize {
        self.text.chars().count()
    }

    #[must_use]
    pub fn selected_range(&self) -> Option<(usize, usize)> {
        let len = self.len_chars();
        let a = self.anchor.min(len);
        let c = self.caret.min(len);
        (a != c).then(|| (a.min(c), a.max(c)))
    }

    #[must_use]
    pub fn is_all_selected(&self) -> bool {
        let len = self.len_chars();
        len > 0 && self.selected_range() == Some((0, len))
    }

    #[must_use]
    pub fn selected_text(&self) -> &str {
        if let Some((lo, hi)) = self.selected_range() {
            let start = char_to_byte_index(&self.text, lo);
            let end = char_to_byte_index(&self.text, hi);
            &self.text[start..end]
        } else {
            &self.text
        }
    }

    pub fn set_caret(&mut self, idx: usize, extend: bool) {
        let clamped = idx.min(self.len_chars());
        self.caret = clamped;
        if !extend {
            self.anchor = clamped;
        }
    }

    pub fn delete_selection(&mut self) -> bool {
        if let Some((lo, hi)) = self.selected_range() {
            let start = char_to_byte_index(&self.text, lo);
            let end = char_to_byte_index(&self.text, hi);
            self.text.replace_range(start..end, "");
            self.anchor = lo;
            self.caret = lo;
            true
        } else {
            false
        }
    }

    pub fn insert_char(&mut self, c: char) -> bool {
        if !is_valid_timecode_char(c) {
            return false;
        }
        let del_count = self.selected_range().map_or(0, |(lo, hi)| hi - lo);
        let remaining_len = self.len_chars().saturating_sub(del_count);
        if remaining_len >= MAX_TIMECODE_LEN {
            return false;
        }
        self.delete_selection();
        let clamped = self.caret.min(self.len_chars());
        let byte_idx = char_to_byte_index(&self.text, clamped);
        self.text.insert(byte_idx, c);
        self.anchor = clamped + 1;
        self.caret = clamped + 1;
        true
    }

    pub fn insert_filtered_str(&mut self, s: &str) -> bool {
        let filtered: String = s
            .chars()
            .filter(|&c| is_valid_timecode_char(c))
            .take(MAX_TIMECODE_LEN)
            .collect();
        if filtered.is_empty() {
            return false;
        }
        let del_count = self.selected_range().map_or(0, |(lo, hi)| hi - lo);
        let remaining_len = self.len_chars().saturating_sub(del_count);
        let room = MAX_TIMECODE_LEN.saturating_sub(remaining_len);
        if room == 0 {
            return false;
        }
        self.delete_selection();
        let chunk: String = filtered.chars().take(room).collect();
        let added = chunk.chars().count();
        let clamped = self.caret.min(self.len_chars());
        let byte_idx = char_to_byte_index(&self.text, clamped);
        self.text.insert_str(byte_idx, &chunk);
        self.anchor = clamped + added;
        self.caret = clamped + added;
        true
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        let len = self.len_chars();
        let clamped = self.caret.min(len);
        if clamped > 0 {
            let start = char_to_byte_index(&self.text, clamped - 1);
            let end = char_to_byte_index(&self.text, clamped);
            self.text.replace_range(start..end, "");
            self.anchor = clamped - 1;
            self.caret = clamped - 1;
        }
    }

    pub fn delete(&mut self) {
        if self.delete_selection() {
            return;
        }
        let len = self.len_chars();
        let clamped = self.caret.min(len);
        if clamped < len {
            let start = char_to_byte_index(&self.text, clamped);
            let end = char_to_byte_index(&self.text, clamped + 1);
            self.text.replace_range(start..end, "");
            self.anchor = clamped;
            self.caret = clamped;
        }
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && let Some((lo, _)) = self.selected_range() {
            self.anchor = lo;
            self.caret = lo;
            return;
        }
        let next = self.caret.min(self.len_chars()).saturating_sub(1);
        self.set_caret(next, extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        let len = self.len_chars();
        if !extend && let Some((_, hi)) = self.selected_range() {
            self.anchor = hi;
            self.caret = hi;
            return;
        }
        let next = (self.caret.min(len) + 1).min(len);
        self.set_caret(next, extend);
    }

    pub fn move_home(&mut self, extend: bool) {
        self.set_caret(0, extend);
    }

    pub fn move_end(&mut self, extend: bool) {
        let len = self.len_chars();
        self.set_caret(len, extend);
    }

    pub fn select_all_text(&mut self) {
        let len = self.len_chars();
        self.anchor = 0;
        self.caret = len;
    }

    #[must_use]
    pub fn split_parts(&self) -> (&str, &str, &str) {
        if let Some((lo, hi)) = self.selected_range() {
            let b_lo = char_to_byte_index(&self.text, lo);
            let b_hi = char_to_byte_index(&self.text, hi);
            (
                &self.text[..b_lo],
                &self.text[b_lo..b_hi],
                &self.text[b_hi..],
            )
        } else {
            let b = char_to_byte_index(&self.text, self.caret.min(self.len_chars()));
            (&self.text[..b], "", &self.text[b..])
        }
    }

    #[must_use]
    pub fn caret_byte_index(&self) -> usize {
        char_to_byte_index(&self.text, self.caret.min(self.len_chars()))
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SegmentSpec {
    pub start: FrameIndex,
    pub end: FrameIndex,
    pub label: Option<String>,
}

impl SegmentSpec {
    #[must_use]
    pub const fn new(start: FrameIndex, end: FrameIndex) -> Self {
        Self {
            start,
            end,
            label: None,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EditSnapshot {
    pub segments: Vec<SegmentSpec>,
    pub active_segment: usize,
    pub pins: Vec<FrameIndex>,
    pub enabled_streams: Vec<StreamIndex>,
    pub merge_segments: bool,
    pub crop: Option<CropEdit>,
}

impl EditSnapshot {
    #[must_use]
    pub fn initial_for_media(index: &MediaIndex) -> Self {
        let end = FrameIndex(index.frame_count());
        let enabled_streams = index
            .streams
            .iter()
            .filter(|s| s.default_enabled)
            .map(|s| s.index)
            .collect();
        Self {
            segments: vec![SegmentSpec::new(FrameIndex(0), end)],
            active_segment: 0,
            pins: Vec::new(),
            enabled_streams,
            merge_segments: true,
            crop: None,
        }
    }

    #[must_use]
    pub fn with_crop(&self, edit: CropEdit) -> Self {
        Self {
            crop: Some(edit),
            ..self.clone()
        }
    }

    /// Returns the index of the closest user-placed pin within `<= tol_frames`,
    /// breaking exact distance ties in favor of the lower index.
    #[must_use]
    pub fn find_pin_near(&self, frame: FrameIndex, tol_frames: usize) -> Option<usize> {
        let mut best: Option<(usize, usize)> = None;
        for (idx, &pin) in self.pins.iter().enumerate() {
            let dist = pin.0.abs_diff(frame.0);
            if dist <= tol_frames && best.is_none_or(|(best_dist, _)| dist < best_dist) {
                best = Some((dist, idx));
            }
        }
        best.map(|(_, idx)| idx)
    }

    /// Toggles a pin near `frame` within `<= tol_frames`, keeping `self.pins`
    /// sorted ascending and deduplicated.
    ///
    /// Returns `(true, frame)` when a new pin was added, or `(false, removed)` when an
    /// existing pin was removed.
    pub fn toggle_pin_near(&mut self, frame: FrameIndex, tol_frames: usize) -> (bool, FrameIndex) {
        if let Some(idx) = self.find_pin_near(frame, tol_frames) {
            let removed = self.pins.remove(idx);
            (false, removed)
        } else {
            let pos = self.pins.partition_point(|&p| p < frame);
            if self.pins.get(pos).copied() != Some(frame) {
                self.pins.insert(pos, frame);
            }
            (true, frame)
        }
    }

    /// Moves pin `idx` to `new_frame`, keeping `self.pins` sorted ascending and deduplicated
    /// if colliding with another pin. Returns the pin's new index, or `None` if out of bounds.
    pub fn move_pin(&mut self, idx: usize, new_frame: FrameIndex) -> Option<usize> {
        if idx >= self.pins.len() {
            return None;
        }
        self.pins.remove(idx);
        let pos = self.pins.partition_point(|&p| p < new_frame);
        if self.pins.get(pos).copied() != Some(new_frame) {
            self.pins.insert(pos, new_frame);
        }
        Some(pos)
    }

    /// Removes the pin at `idx`. Returns `false` when `idx` is out of bounds.
    pub fn remove_pin(&mut self, idx: usize) -> bool {
        if idx >= self.pins.len() {
            return false;
        }
        self.pins.remove(idx);
        true
    }

    /// Moves the segment at `from` to index `to`, keeping `active_segment` pointing to the
    /// same logical segment. Returns `true` when the segment order changed.
    pub fn move_segment(&mut self, from: usize, to: usize) -> bool {
        if from >= self.segments.len() || to >= self.segments.len() || from == to {
            return false;
        }
        let item = self.segments.remove(from);
        self.segments.insert(to, item);
        if self.active_segment == from {
            self.active_segment = to;
        } else if from < self.active_segment && self.active_segment <= to {
            self.active_segment -= 1;
        } else if to <= self.active_segment && self.active_segment < from {
            self.active_segment += 1;
        }
        true
    }

    /// Splits `self.segments[seg_idx]` at `split_frame`, keeping the left portion
    /// `[start, split_frame)` with its existing label and inserting `[split_frame, end)`
    /// right after it as the new `active_segment`.
    ///
    /// Returns `false` without mutating when `seg_idx` is out of bounds or `split_frame`
    /// is not strictly interior (`start < split_frame` and `split_frame + 1 < end`).
    pub fn split_segment_at(&mut self, seg_idx: usize, split_frame: FrameIndex) -> bool {
        let Some(seg) = self.segments.get(seg_idx) else {
            return false;
        };
        if split_frame.0 <= seg.start.0 || split_frame.0.saturating_add(1) >= seg.end.0 {
            return false;
        }
        let orig_end = seg.end;
        self.segments[seg_idx].end = split_frame;
        self.segments
            .insert(seg_idx + 1, SegmentSpec::new(split_frame, orig_end));
        self.active_segment = seg_idx + 1;
        true
    }

    #[must_use]
    pub fn requested_kept_ranges(&self) -> Vec<RequestedRange> {
        self.segments
            .iter()
            .filter_map(|seg| RequestedRange::new(seg.start, seg.end).ok())
            .collect()
    }

    /// Resolves the kept clip spans for timeline display, audition looping, and export.
    #[must_use]
    pub fn resolve_kept(&self, index: &MediaIndex) -> Vec<SafeCutRange> {
        self.requested_kept_ranges()
            .into_iter()
            .filter_map(|req| resolve_safe_cut(index, req).ok())
            .collect()
    }
}

/// Multi-resolution GPU-ready thumbnail cache:
/// - Permanently pins LOD-0 overview tiles for the loaded clip so zooming/panning never flashes black.
/// - Stores up to 256 zoomed LOD tiles (`~14 MiB` max at 160x90 BGRA) with LRU eviction.
#[derive(Default)]
pub struct ThumbLruCache {
    overview_total: usize,
    overview: HashMap<usize, Arc<RenderImage>>,
    tiles: HashMap<ThumbKey, Arc<RenderImage>>,
    order: VecDeque<ThumbKey>,
}

impl ThumbLruCache {
    pub fn clear(&mut self) {
        self.overview_total = 0;
        self.overview.clear();
        self.tiles.clear();
        self.order.clear();
    }

    pub fn set_overview_total(&mut self, total: usize) {
        if self.overview_total != total && total > 0 {
            self.overview_total = total;
        }
    }

    pub fn insert_bgra(&mut self, key: ThumbKey, width: u32, height: u32, bgra: Vec<u8>) {
        let Some(img) = RgbaImage::from_raw(width, height, bgra) else {
            return;
        };
        let mut frames = SmallVec::<[Frame; 1]>::new();
        frames.push(Frame::new(img));
        let render_img = Arc::new(RenderImage::new(frames));

        if key.lod == 0 {
            self.overview.insert(key.tile_idx, render_img);
            return;
        }

        if !self.tiles.contains_key(&key) {
            if self.order.len() >= MAX_ZOOM_THUMB_TILES
                && let Some(evicted) = self.order.pop_front()
            {
                self.tiles.remove(&evicted);
            }
            self.order.push_back(key);
        }
        self.tiles.insert(key, render_img);
    }

    #[must_use]
    pub fn has_exact(&self, key: ThumbKey) -> bool {
        if key.lod == 0 {
            self.overview.contains_key(&key.tile_idx)
        } else {
            self.tiles.contains_key(&key)
        }
    }

    /// Returns the exact tile if decoded, or walks down coarser LODs to the pinned LOD-0 overview
    /// so zooming and panning never flash blank tiles.
    #[must_use]
    pub fn lookup_with_fallback(
        &self,
        key: ThumbKey,
        total_tiles: usize,
    ) -> Option<Arc<RenderImage>> {
        if key.lod == 0 {
            if let Some(img) = self.overview.get(&key.tile_idx) {
                return Some(Arc::clone(img));
            }
        } else {
            if let Some(img) = self.tiles.get(&key) {
                return Some(Arc::clone(img));
            }
            for shift in 1..key.lod {
                let parent = ThumbKey {
                    lod: key.lod - shift,
                    tile_idx: key.tile_idx >> shift,
                };
                if let Some(img) = self.tiles.get(&parent) {
                    return Some(Arc::clone(img));
                }
            }
        }

        if self.overview_total > 0 && total_tiles > 0 {
            let norm = (key.tile_idx as f64 + 0.5) / (total_tiles as f64);
            let ov_idx = ((norm * self.overview_total as f64).floor() as usize)
                .min(self.overview_total.saturating_sub(1));
            if let Some(img) = self.overview.get(&ov_idx) {
                return Some(Arc::clone(img));
            }
            // Nearest available overview tile as last resort during initial clip load.
            if let Some((_, img)) = self
                .overview
                .iter()
                .min_by_key(|&(&k, _)| k.abs_diff(ov_idx))
            {
                return Some(Arc::clone(img));
            }
        }
        None
    }

    #[must_use]
    pub fn exact_count_in_range(&self, lod: u8, first: usize, last_excl: usize) -> usize {
        (first..last_excl)
            .filter(|&tile_idx| self.has_exact(ThumbKey { lod, tile_idx }))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shear_domain::UndoStack;

    fn sample_snapshot(active_segment: usize) -> EditSnapshot {
        EditSnapshot {
            segments: vec![
                SegmentSpec {
                    start: FrameIndex(0),
                    end: FrameIndex(30),
                    label: Some("Intro".to_owned()),
                },
                SegmentSpec {
                    start: FrameIndex(30),
                    end: FrameIndex(60),
                    label: Some("Middle".to_owned()),
                },
                SegmentSpec {
                    start: FrameIndex(60),
                    end: FrameIndex(90),
                    label: Some("Outro".to_owned()),
                },
                SegmentSpec {
                    start: FrameIndex(90),
                    end: FrameIndex(120),
                    label: Some("Bonus".to_owned()),
                },
            ],
            active_segment,
            pins: Vec::new(),
            enabled_streams: vec![StreamIndex(0)],
            merge_segments: true,
            crop: None,
        }
    }

    fn labels(snap: &EditSnapshot) -> Vec<&str> {
        snap.segments
            .iter()
            .filter_map(|s| s.label.as_deref())
            .collect()
    }

    #[test]
    fn move_segment_reorders_forward_and_tracks_active_segment() {
        // Case 1: Moving the active segment itself forward (0 -> 2).
        let mut snap = sample_snapshot(0);
        assert!(snap.move_segment(0, 2));
        assert_eq!(labels(&snap), vec!["Middle", "Outro", "Intro", "Bonus"]);
        assert_eq!(snap.active_segment, 2);
        assert_eq!(
            snap.segments[snap.active_segment].label.as_deref(),
            Some("Intro")
        );

        // Case 2: Active segment lies inside (from, to] -> shifts left by 1.
        let mut snap_mid = sample_snapshot(2);
        assert!(snap_mid.move_segment(0, 2));
        assert_eq!(snap_mid.active_segment, 1);
        assert_eq!(
            snap_mid.segments[snap_mid.active_segment].label.as_deref(),
            Some("Outro")
        );

        // Active segment outside moved span stays untouched.
        let mut snap_after = sample_snapshot(3);
        assert!(snap_after.move_segment(0, 2));
        assert_eq!(snap_after.active_segment, 3);
        assert_eq!(
            snap_after.segments[snap_after.active_segment]
                .label
                .as_deref(),
            Some("Bonus")
        );
    }

    #[test]
    fn move_segment_reorders_backward_and_tracks_active_segment() {
        // Case 1: Moving the active segment itself backward (3 -> 1).
        let mut snap = sample_snapshot(3);
        assert!(snap.move_segment(3, 1));
        assert_eq!(labels(&snap), vec!["Intro", "Bonus", "Middle", "Outro"]);
        assert_eq!(snap.active_segment, 1);
        assert_eq!(
            snap.segments[snap.active_segment].label.as_deref(),
            Some("Bonus")
        );

        // Case 3: Active segment lies inside [to, from) -> shifts right by 1.
        let mut snap_mid = sample_snapshot(1);
        assert!(snap_mid.move_segment(3, 1));
        assert_eq!(snap_mid.active_segment, 2);
        assert_eq!(
            snap_mid.segments[snap_mid.active_segment].label.as_deref(),
            Some("Middle")
        );

        // Active segment before moved span stays untouched.
        let mut snap_before = sample_snapshot(0);
        assert!(snap_before.move_segment(3, 1));
        assert_eq!(snap_before.active_segment, 0);
        assert_eq!(
            snap_before.segments[snap_before.active_segment]
                .label
                .as_deref(),
            Some("Intro")
        );
    }

    #[test]
    fn move_segment_guards_noop_and_out_of_bounds() {
        let mut snap = sample_snapshot(1);
        let original = snap.clone();

        assert!(!snap.move_segment(1, 1));
        assert!(!snap.move_segment(4, 1));
        assert!(!snap.move_segment(1, 4));
        assert!(!snap.move_segment(99, 100));
        assert_eq!(snap, original);
    }

    #[test]
    fn split_segment_at_divides_segment_preserves_left_label_and_selects_right() {
        let mut snap = sample_snapshot(0);
        assert!(snap.split_segment_at(1, FrameIndex(45)));
        assert_eq!(snap.segments.len(), 5);
        assert_eq!(snap.active_segment, 2);
        assert_eq!(
            snap.segments[1],
            SegmentSpec {
                start: FrameIndex(30),
                end: FrameIndex(45),
                label: Some("Middle".to_owned()),
            }
        );
        assert_eq!(
            snap.segments[2],
            SegmentSpec::new(FrameIndex(45), FrameIndex(60))
        );
        assert_eq!(snap.segments[3].label.as_deref(), Some("Outro"));
        assert_eq!(snap.segments[4].label.as_deref(), Some("Bonus"));
    }

    #[test]
    fn split_segment_at_rejects_boundary_tail_and_out_of_bounds_frames() {
        let mut snap = sample_snapshot(1);
        let original = snap.clone();

        // Boundaries, tail frame (end - 1), outside segment, and out-of-bounds index all no-op.
        assert!(!snap.split_segment_at(1, FrameIndex(29)));
        assert!(!snap.split_segment_at(1, FrameIndex(30)));
        assert!(!snap.split_segment_at(1, FrameIndex(59)));
        assert!(!snap.split_segment_at(1, FrameIndex(60)));
        assert!(!snap.split_segment_at(1, FrameIndex(75)));
        assert!(!snap.split_segment_at(4, FrameIndex(45)));
        assert_eq!(snap, original);

        // Minimal splittable span is 3 frames: [10, 13) splits at 11 -> [10, 11) + [11, 13).
        let mut tiny = EditSnapshot {
            segments: vec![SegmentSpec::new(FrameIndex(10), FrameIndex(12))],
            active_segment: 0,
            pins: Vec::new(),
            enabled_streams: vec![StreamIndex(0)],
            merge_segments: true,
            crop: None,
        };
        assert!(!tiny.split_segment_at(0, FrameIndex(11)));

        tiny.segments[0].end = FrameIndex(13);
        assert!(tiny.split_segment_at(0, FrameIndex(11)));
        assert_eq!(
            tiny.segments,
            vec![
                SegmentSpec::new(FrameIndex(10), FrameIndex(11)),
                SegmentSpec::new(FrameIndex(11), FrameIndex(13)),
            ]
        );
        assert_eq!(tiny.active_segment, 1);
    }

    #[test]
    fn pins_toggle_find_move_dedup_and_remove_maintain_sorted_invariant() {
        let mut snap = sample_snapshot(0);

        // Toggle inserts in ascending sorted order regardless of insertion order.
        assert_eq!(
            snap.toggle_pin_near(FrameIndex(90), 2),
            (true, FrameIndex(90))
        );
        assert_eq!(
            snap.toggle_pin_near(FrameIndex(20), 2),
            (true, FrameIndex(20))
        );
        assert_eq!(
            snap.toggle_pin_near(FrameIndex(50), 2),
            (true, FrameIndex(50))
        );
        assert_eq!(
            snap.pins,
            vec![FrameIndex(20), FrameIndex(50), FrameIndex(90)]
        );

        // Closest pin wins within tolerance, exact ties break to lower index.
        assert_eq!(snap.find_pin_near(FrameIndex(22), 2), Some(0));
        assert_eq!(snap.find_pin_near(FrameIndex(23), 2), None);
        assert_eq!(snap.find_pin_near(FrameIndex(35), 15), Some(0));
        assert_eq!(snap.find_pin_near(FrameIndex(36), 15), Some(1));

        // Toggling near an existing pin removes it and reports the removed frame.
        assert_eq!(
            snap.toggle_pin_near(FrameIndex(52), 3),
            (false, FrameIndex(50))
        );
        assert_eq!(snap.pins, vec![FrameIndex(20), FrameIndex(90)]);

        // Moving re-sorts cleanly and returns the new index.
        assert_eq!(snap.move_pin(0, FrameIndex(110)), Some(1));
        assert_eq!(snap.pins, vec![FrameIndex(90), FrameIndex(110)]);
        assert_eq!(snap.move_pin(1, FrameIndex(15)), Some(0));
        assert_eq!(snap.pins, vec![FrameIndex(15), FrameIndex(90)]);

        // Colliding move deduplicates instead of leaving two identical pins.
        assert_eq!(snap.move_pin(0, FrameIndex(90)), Some(0));
        assert_eq!(snap.pins, vec![FrameIndex(90)]);
        assert_eq!(snap.move_pin(5, FrameIndex(10)), None);

        // Remove guards bounds cleanly.
        assert!(!snap.remove_pin(3));
        assert!(snap.remove_pin(0));
        assert!(snap.pins.is_empty());
    }

    #[test]
    fn undo_redo_roundtrips_pin_drop_move_trim_split_and_delete() {
        let initial = EditSnapshot {
            segments: vec![SegmentSpec::new(FrameIndex(0), FrameIndex(300))],
            active_segment: 0,
            pins: Vec::new(),
            enabled_streams: vec![StreamIndex(0)],
            merge_segments: true,
            crop: None,
        };
        let mut stack = UndoStack::new(initial.clone(), 64);

        // 1. Drop pin at frame 60
        let mut s1 = stack.current().clone();
        assert_eq!(
            s1.toggle_pin_near(FrameIndex(60), 2),
            (true, FrameIndex(60))
        );
        stack.push(s1.clone());

        // 2. Move pin 60 -> 90
        let mut s2 = stack.current().clone();
        assert_eq!(s2.move_pin(0, FrameIndex(90)), Some(0));
        stack.push(s2.clone());

        // 3. Trim clip start to snapped pin 90 and end to 240
        let mut s3 = stack.current().clone();
        s3.segments[0].start = FrameIndex(90);
        s3.segments[0].end = FrameIndex(240);
        stack.push(s3.clone());

        // 4. Split clip (S) at frame 165 -> [90, 165) and [165, 240)
        let mut s4 = stack.current().clone();
        assert!(s4.split_segment_at(0, FrameIndex(165)));
        stack.push(s4.clone());

        // 5. Delete pin at index 0
        let mut s5 = stack.current().clone();
        assert!(s5.remove_pin(0));
        stack.push(s5.clone());

        assert!(stack.current().pins.is_empty());
        assert_eq!(stack.current().segments.len(), 2);

        // Walk all 5 steps back via undo
        assert_eq!(stack.undo(), Some(&s4));
        assert_eq!(stack.current().pins, vec![FrameIndex(90)]);
        assert_eq!(stack.undo(), Some(&s3));
        assert_eq!(stack.current().segments.len(), 1);
        assert_eq!(stack.undo(), Some(&s2));
        assert_eq!(stack.current().segments[0].start, FrameIndex(0));
        assert_eq!(stack.undo(), Some(&s1));
        assert_eq!(stack.current().pins, vec![FrameIndex(60)]);
        assert_eq!(stack.undo(), Some(&initial));
        assert!(stack.current().pins.is_empty());
        assert!(!stack.can_undo());

        // Walk all 5 steps forward via redo
        assert_eq!(stack.redo(), Some(&s1));
        assert_eq!(stack.redo(), Some(&s2));
        assert_eq!(stack.redo(), Some(&s3));
        assert_eq!(stack.redo(), Some(&s4));
        assert_eq!(stack.redo(), Some(&s5));
        assert!(!stack.can_redo());
    }

    #[test]
    fn timecode_editor_open_select_all_and_replace_on_first_type() {
        let mut ed = TimecodeEditor::open("00:00:05.500".to_owned());
        assert_eq!(ed.text, "00:00:05.500");
        assert_eq!(ed.anchor, 0);
        assert_eq!(ed.caret, 12);
        assert!(ed.is_all_selected());

        assert!(ed.insert_char('1'));
        assert_eq!(ed.text, "1");
        assert_eq!(ed.caret, 1);
        assert!(!ed.is_all_selected());
        assert_eq!(ed.selected_range(), None);

        assert!(ed.insert_char('2'));
        assert!(ed.insert_char('0'));
        assert!(ed.insert_char('f'));
        assert_eq!(ed.text, "120f");
        assert_eq!(ed.caret, 4);

        assert!(!ed.insert_char('x'));
        assert!(!ed.insert_char(' '));
        assert_eq!(ed.text, "120f");
        assert_eq!(ed.caret, 4);
    }

    #[test]
    fn timecode_editor_caret_navigation_mid_insert_backspace_and_delete() {
        let mut ed = TimecodeEditor::open("01:23".to_owned());

        ed.move_left(false);
        assert!(!ed.is_all_selected());
        assert_eq!(ed.caret, 0);
        assert_eq!(ed.split_parts(), ("", "", "01:23"));

        ed.move_right(false);
        ed.move_right(false);
        assert_eq!(ed.caret, 2);
        assert_eq!(ed.split_parts(), ("01", "", ":23"));
        assert!(ed.insert_char('0'));
        assert_eq!(ed.text, "010:23");
        assert_eq!(ed.caret, 3);

        ed.backspace();
        assert_eq!(ed.text, "01:23");
        assert_eq!(ed.caret, 2);
        ed.delete();
        assert_eq!(ed.text, "0123");
        assert_eq!(ed.caret, 2);

        ed.move_home(false);
        assert_eq!(ed.caret, 0);
        ed.backspace();
        assert_eq!(ed.text, "0123");
        ed.move_end(false);
        assert_eq!(ed.caret, 4);
        ed.delete();
        assert_eq!(ed.text, "0123");

        ed.select_all_text();
        assert!(ed.is_all_selected());
        ed.move_right(false);
        assert!(!ed.is_all_selected());
        assert_eq!(ed.caret, 4);

        ed.select_all_text();
        ed.backspace();
        assert!(ed.text.is_empty());
        assert_eq!(ed.caret, 0);
        assert!(!ed.is_all_selected());

        let mut ed2 = TimecodeEditor::open("12.5s".to_owned());
        ed2.delete();
        assert!(ed2.text.is_empty());
        assert_eq!(ed2.caret, 0);
        assert!(!ed2.is_all_selected());
    }

    #[test]
    fn timecode_editor_paste_filters_invalid_chars_and_enforces_cap() {
        let mut ed = TimecodeEditor::open("00:00:00.000".to_owned());

        assert!(!ed.insert_filtered_str("hello world!"));
        assert_eq!(ed.text, "00:00:00.000");
        assert!(ed.is_all_selected());

        assert!(ed.insert_filtered_str("  01:15.500 (take 2) "));
        assert_eq!(ed.text, "01:15.5002");
        assert_eq!(ed.caret, 10);
        assert!(!ed.is_all_selected());

        assert!(ed.insert_filtered_str("1234567890"));
        assert_eq!(ed.text.chars().count(), MAX_TIMECODE_LEN);
        assert!(!ed.insert_char('9'));
        assert!(!ed.insert_filtered_str("99"));
    }

    #[test]
    fn timecode_editor_pointer_caret_placement_drag_selection_and_shift_arrows() {
        let boundaries: Vec<f32> = (0..=12).map(|i| i as f32 * 7.5).collect();
        assert_eq!(nearest_boundary_index(-5.0, &boundaries), 0);
        assert_eq!(nearest_boundary_index(2.0, &boundaries), 0);
        assert_eq!(nearest_boundary_index(4.0, &boundaries), 1);
        assert_eq!(nearest_boundary_index(45.0, &boundaries), 6);
        assert_eq!(nearest_boundary_index(60.0, &boundaries), 8);
        assert_eq!(nearest_boundary_index(86.0, &boundaries), 11);
        assert_eq!(nearest_boundary_index(89.0, &boundaries), 12);
        assert_eq!(nearest_boundary_index(120.0, &boundaries), 12);

        let mut ed = TimecodeEditor::open("00:00:05.500".to_owned());
        ed.set_caret(nearest_boundary_index(45.0, &boundaries), false);
        assert_eq!(ed.selected_range(), None);
        assert_eq!(ed.caret, 6);

        ed.set_caret(nearest_boundary_index(60.0, &boundaries), true);
        assert_eq!(ed.selected_range(), Some((6, 8)));
        assert_eq!(ed.selected_text(), "05");
        assert_eq!(ed.split_parts(), ("00:00:", "05", ".500"));

        assert!(ed.insert_filtered_str("12"));
        assert_eq!(ed.text, "00:00:12.500");
        assert_eq!(ed.caret, 8);
        assert_eq!(ed.selected_range(), None);

        ed.move_left(true);
        ed.move_left(true);
        assert_eq!(ed.selected_range(), Some((6, 8)));
        assert_eq!(ed.selected_text(), "12");
        assert!(ed.insert_char('9'));
        assert_eq!(ed.text, "00:00:9.500");
        assert_eq!(ed.caret, 7);

        ed.move_end(true);
        assert_eq!(ed.selected_text(), ".500");
        ed.backspace();
        assert_eq!(ed.text, "00:00:9");
        assert_eq!(ed.caret, 7);
    }
}
