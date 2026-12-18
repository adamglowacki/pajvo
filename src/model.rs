use std::path::PathBuf;
use unicode_segmentation::UnicodeSegmentation;

/// Axis-aligned rectangle in PDF points (top-left origin matching Poppler/Cairo coordinates).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        let (x, width) = if width < 0.0 {
            (x + width, -width)
        } else {
            (x, width)
        };
        let (y, height) = if height < 0.0 {
            (y + height, -height)
        } else {
            (y, height)
        };
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    pub fn center_x(&self) -> f64 {
        self.x + self.width * 0.5
    }

    pub fn center_y(&self) -> f64 {
        self.y + self.height * 0.5
    }

    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }

    pub fn expanded(&self, margin_x: f64, margin_y: f64) -> Self {
        Self::new(
            self.x - margin_x,
            self.y - margin_y,
            self.width + 2.0 * margin_x,
            self.height + 2.0 * margin_y,
        )
    }

    pub fn intersects(&self, other: &Rect) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    pub fn union(&self, other: &Rect) -> Rect {
        let min_x = self.x.min(other.x);
        let min_y = self.y.min(other.y);
        let max_x = self.right().max(other.right());
        let max_y = self.bottom().max(other.bottom());
        Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    /// A row of character rectangles (comb field), ordered left-to-right.
    Comb { boxes: Vec<Rect> },
    /// A dotted, dashed, or solid baseline for freeform text.
    Line {
        x_start: f64,
        x_end: f64,
        baseline_y: f64,
        max_height: f64,
    },
    /// Manually placed freeform text at an arbitrary point on the page.
    FreeText {
        x: f64,
        baseline_y: f64,
        max_width: f64,
        font_size: f64,
    },
    /// A checkbox rectangle that can be toggled with a crossmark (X).
    Checkbox { rect: Rect, checked: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    NorthWest,
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormField {
    pub id: u64,
    pub page_index: usize,
    pub kind: FieldKind,
    pub text: String,
    pub font_index: usize,
    /// Optional explicit font size in PDF points (`None` = automatic sizing).
    pub font_size: Option<f64>,
    pub auto_detected: bool,
}

impl FormField {
    pub fn bounding_rect(&self) -> Rect {
        match &self.kind {
            FieldKind::Comb { boxes } => {
                let mut iter = boxes.iter();
                if let Some(first) = iter.next() {
                    iter.fold(*first, |acc, r| acc.union(r))
                } else {
                    Rect::new(0.0, 0.0, 0.0, 0.0)
                }
            }
            FieldKind::Line {
                x_start,
                x_end,
                baseline_y,
                max_height,
            } => Rect::new(*x_start, baseline_y - *max_height, x_end - x_start, *max_height + 4.0),
            FieldKind::FreeText {
                x,
                baseline_y,
                max_width,
                font_size,
            } => {
                let sz = self.font_size.unwrap_or(*font_size);
                Rect::new(*x, baseline_y - sz * 1.15, *max_width, sz * 1.45)
            }
            FieldKind::Checkbox { rect, .. } => *rect,
        }
    }

    /// Whether this field has user-entered content that should be rendered/exported.
    pub fn has_content(&self) -> bool {
        match &self.kind {
            FieldKind::Checkbox { checked, .. } => *checked,
            _ => !self.text.is_empty(),
        }
    }

    /// Toggle checked state if this is a checkbox; returns `true` if toggled.
    pub fn toggle_checkbox(&mut self) -> bool {
        if let FieldKind::Checkbox { checked, .. } = &mut self.kind {
            *checked = !*checked;
            true
        } else {
            false
        }
    }

    /// Translate the field geometry by `(dx, dy)` in PDF points.
    pub fn translate(&mut self, dx: f64, dy: f64) {
        match &mut self.kind {
            FieldKind::Comb { boxes } => {
                for b in boxes {
                    b.x += dx;
                    b.y += dy;
                }
            }
            FieldKind::Line {
                x_start,
                x_end,
                baseline_y,
                ..
            } => {
                *x_start += dx;
                *x_end += dx;
                *baseline_y += dy;
            }
            FieldKind::FreeText { x, baseline_y, .. } => {
                *x += dx;
                *baseline_y += dy;
            }
            FieldKind::Checkbox { rect, .. } => {
                rect.x += dx;
                rect.y += dy;
            }
        }
    }

    /// Resize this field relative to its pre-drag snapshot `orig` by dragging `handle` by `(dx, dy)` PDF points.
    pub fn resize_from(&mut self, orig: &FormField, handle: ResizeHandle, dx: f64, dy: f64) {
        let orig_bb = orig.bounding_rect();
        let moves_left = matches!(
            handle,
            ResizeHandle::NorthWest | ResizeHandle::West | ResizeHandle::SouthWest
        );
        let moves_right = matches!(
            handle,
            ResizeHandle::NorthEast | ResizeHandle::East | ResizeHandle::SouthEast
        );
        let moves_top = matches!(
            handle,
            ResizeHandle::NorthWest | ResizeHandle::North | ResizeHandle::NorthEast
        );
        let moves_bottom = matches!(
            handle,
            ResizeHandle::SouthWest | ResizeHandle::South | ResizeHandle::SouthEast
        );

        let mut left = orig_bb.x + if moves_left { dx } else { 0.0 };
        let mut right = orig_bb.right() + if moves_right { dx } else { 0.0 };
        let mut top = orig_bb.y + if moves_top { dy } else { 0.0 };
        let mut bottom = orig_bb.bottom() + if moves_bottom { dy } else { 0.0 };

        match &orig.kind {
            FieldKind::FreeText {
                baseline_y,
                font_size,
                ..
            } => {
                let min_w = 20.0;
                let min_h = 4.0 * 1.45;
                let max_h = 36.0 * 1.45;
                if moves_left {
                    left = left.min(right - min_w);
                }
                if moves_right {
                    right = right.max(left + min_w);
                }
                if moves_top {
                    top = top.clamp(bottom - max_h, bottom - min_h);
                }
                if moves_bottom {
                    bottom = bottom.clamp(top + min_h, top + max_h);
                }

                let new_w = (right - left).max(min_w);
                if moves_top || moves_bottom {
                    let new_h = (bottom - top).clamp(min_h, max_h);
                    let new_sz = (new_h / 1.45).clamp(4.0, 36.0);
                    let new_baseline_y = if moves_top && !moves_bottom {
                        bottom - new_sz * 0.30
                    } else {
                        top + new_sz * 1.15
                    };
                    self.kind = FieldKind::FreeText {
                        x: left,
                        baseline_y: new_baseline_y,
                        max_width: new_w,
                        font_size: new_sz,
                    };
                    self.font_size = Some(new_sz);
                } else {
                    self.kind = FieldKind::FreeText {
                        x: left,
                        baseline_y: *baseline_y,
                        max_width: new_w,
                        font_size: *font_size,
                    };
                    self.font_size = orig.font_size;
                }
            }
            FieldKind::Line { .. } => {
                let min_w = 16.0;
                let min_h = 10.0;
                let max_h = 54.0;
                if moves_left {
                    left = left.min(right - min_w);
                }
                if moves_right {
                    right = right.max(left + min_w);
                }
                if moves_top {
                    top = top.clamp(bottom - max_h, bottom - min_h);
                }
                if moves_bottom {
                    bottom = bottom.clamp(top + min_h, top + max_h);
                }
                let new_max_h = (bottom - top - 4.0).clamp(6.0, 50.0);
                let new_baseline_y = bottom - 4.0;
                self.kind = FieldKind::Line {
                    x_start: left,
                    x_end: right,
                    baseline_y: new_baseline_y,
                    max_height: new_max_h,
                };
                if moves_top || moves_bottom {
                    self.font_size = Some((new_max_h * 0.72).clamp(4.0, 36.0));
                } else {
                    self.font_size = orig.font_size;
                }
            }
            FieldKind::Comb { boxes } => {
                let min_w = (boxes.len().max(1) as f64 * 6.0).max(8.0);
                let min_h = 8.0;
                if moves_left {
                    left = left.min(right - min_w);
                }
                if moves_right {
                    right = right.max(left + min_w);
                }
                if moves_top {
                    top = top.min(bottom - min_h);
                }
                if moves_bottom {
                    bottom = bottom.max(top + min_h);
                }
                let new_w = (right - left).max(min_w);
                let new_h = (bottom - top).max(min_h);
                let orig_w = orig_bb.width.max(1e-6);
                let orig_h = orig_bb.height.max(1e-6);
                let scaled_boxes: Vec<Rect> = boxes
                    .iter()
                    .map(|b| {
                        let rx = (b.x - orig_bb.x) / orig_w;
                        let ry = (b.y - orig_bb.y) / orig_h;
                        let rw = b.width / orig_w;
                        let rh = b.height / orig_h;
                        Rect::new(left + rx * new_w, top + ry * new_h, rw * new_w, rh * new_h)
                    })
                    .collect();
                self.kind = FieldKind::Comb {
                    boxes: scaled_boxes,
                };
                self.font_size = orig.font_size;
            }
            FieldKind::Checkbox { checked, .. } => {
                let min_dim = 6.0;
                if moves_left {
                    left = left.min(right - min_dim);
                }
                if moves_right {
                    right = right.max(left + min_dim);
                }
                if moves_top {
                    top = top.min(bottom - min_dim);
                }
                if moves_bottom {
                    bottom = bottom.max(top + min_dim);
                }
                self.kind = FieldKind::Checkbox {
                    rect: Rect::new(left, top, right - left, bottom - top),
                    checked: *checked,
                };
            }
        }
    }

    /// Hit test in PDF coordinates.
    /// Returns `Some(cell_or_cursor_hint)`:
    /// - For `Comb`, returns `Some(cell_idx)`
    /// - For `Line` / `FreeText`, returns `Some(end_grapheme_index)`
    /// - For `Checkbox`, returns `Some(0)`
    pub fn hit_test(&self, px: f64, py: f64) -> Option<usize> {
        match &self.kind {
            FieldKind::Comb { boxes } => {
                // Direct cell hit first
                for (i, b) in boxes.iter().enumerate() {
                    if b.expanded(1.5, 2.0).contains(px, py) {
                        return Some(i);
                    }
                }
                // Check overall comb bounds (e.g. small gap between boxes) -> nearest cell
                if self.bounding_rect().expanded(2.0, 2.0).contains(px, py) {
                    let nearest = boxes
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| {
                            let da = (a.center_x() - px).abs();
                            let db = (b.center_x() - px).abs();
                            da.total_cmp(&db)
                        })
                        .map(|(i, _)| i)?;
                    return Some(nearest);
                }
                None
            }
            FieldKind::Line { .. } | FieldKind::FreeText { .. } => {
                if self.bounding_rect().expanded(3.0, 4.0).contains(px, py) {
                    Some(self.grapheme_len())
                } else {
                    None
                }
            }
            FieldKind::Checkbox { rect, .. } => {
                if rect.expanded(2.5, 2.5).contains(px, py) {
                    Some(0)
                } else {
                    None
                }
            }
        }
    }

    pub fn grapheme_len(&self) -> usize {
        self.text.graphemes(true).count()
    }

    pub fn max_cursor(&self) -> usize {
        match &self.kind {
            FieldKind::Comb { boxes } => boxes.len(),
            FieldKind::Line { .. } | FieldKind::FreeText { .. } => self.grapheme_len(),
            FieldKind::Checkbox { .. } => 0,
        }
    }

    /// Insert text (single typed char or pasted string) at `cursor`, returning the updated cursor.
    pub fn insert_text(&mut self, cursor: usize, input: &str) -> usize {
        if let FieldKind::Checkbox { checked, .. } = &mut self.kind {
            if input.chars().any(|c| matches!(c, 'x' | 'X' | '✓' | '✔' | ' ')) {
                *checked = !*checked;
            }
            return 0;
        }
        let filtered: String = input
            .chars()
            .filter(|c| !c.is_control() || *c == ' ')
            .collect();
        if filtered.is_empty() {
            return cursor;
        }

        match &self.kind {
            FieldKind::Comb { boxes } => {
                let cap = boxes.len();
                if cap == 0 {
                    return 0;
                }
                let mut cells: Vec<String> =
                    self.text.graphemes(true).map(|g| g.to_string()).collect();
                let mut pos = cursor.min(cap);
                for g in filtered.graphemes(true) {
                    if pos >= cap {
                        break;
                    }
                    while cells.len() < pos {
                        cells.push(" ".to_string());
                    }
                    if pos < cells.len() {
                        cells[pos] = g.to_string();
                    } else {
                        cells.push(g.to_string());
                    }
                    pos += 1;
                }
                trim_trailing_spaces(&mut cells);
                self.text = cells.concat();
                pos.min(cap)
            }
            FieldKind::Line { .. } | FieldKind::FreeText { .. } => {
                let mut graphemes: Vec<String> =
                    self.text.graphemes(true).map(|g| g.to_string()).collect();
                let pos = cursor.min(graphemes.len());
                let new_g: Vec<String> = filtered.graphemes(true).map(|g| g.to_string()).collect();
                let count = new_g.len();
                graphemes.splice(pos..pos, new_g);
                self.text = graphemes.concat();
                pos + count
            }
            FieldKind::Checkbox { .. } => 0,
        }
    }

    /// Backspace at `cursor`, returning the updated cursor.
    pub fn backspace(&mut self, cursor: usize) -> usize {
        match &mut self.kind {
            FieldKind::Checkbox { checked, .. } => {
                *checked = false;
                0
            }
            FieldKind::Comb { boxes } => {
                let cap = boxes.len();
                if cursor == 0 || cap == 0 {
                    return 0;
                }
                let target = (cursor - 1).min(cap - 1);
                let mut cells: Vec<String> =
                    self.text.graphemes(true).map(|g| g.to_string()).collect();
                if target < cells.len() {
                    cells[target] = " ".to_string();
                    trim_trailing_spaces(&mut cells);
                    self.text = cells.concat();
                }
                target
            }
            FieldKind::Line { .. } | FieldKind::FreeText { .. } => {
                if cursor == 0 {
                    return 0;
                }
                let mut graphemes: Vec<String> =
                    self.text.graphemes(true).map(|g| g.to_string()).collect();
                let target = (cursor - 1).min(graphemes.len().saturating_sub(1));
                if target < graphemes.len() {
                    graphemes.remove(target);
                    self.text = graphemes.concat();
                    target
                } else {
                    0
                }
            }
        }
    }

    /// Delete character at `cursor`.
    pub fn delete_at(&mut self, cursor: usize) {
        match &mut self.kind {
            FieldKind::Checkbox { checked, .. } => {
                *checked = false;
            }
            FieldKind::Comb { .. } => {
                let mut cells: Vec<String> =
                    self.text.graphemes(true).map(|g| g.to_string()).collect();
                if cursor < cells.len() {
                    cells[cursor] = " ".to_string();
                    trim_trailing_spaces(&mut cells);
                    self.text = cells.concat();
                }
            }
            FieldKind::Line { .. } | FieldKind::FreeText { .. } => {
                let mut graphemes: Vec<String> =
                    self.text.graphemes(true).map(|g| g.to_string()).collect();
                if cursor < graphemes.len() {
                    graphemes.remove(cursor);
                    self.text = graphemes.concat();
                }
            }
        }
    }

    pub fn kind_label(&self) -> String {
        match &self.kind {
            FieldKind::Comb { boxes } => {
                if boxes.len() == 1 {
                    "Character box (1 cell)".to_string()
                } else {
                    format!("Character boxes ({} cells)", boxes.len())
                }
            }
            FieldKind::Line { .. } => "Text line".to_string(),
            FieldKind::FreeText { .. } => "Free text".to_string(),
            FieldKind::Checkbox { checked, .. } => {
                if *checked {
                    "Checkbox (checked)".to_string()
                } else {
                    "Checkbox (unchecked)".to_string()
                }
            }
        }
    }
}

fn trim_trailing_spaces(cells: &mut Vec<String>) {
    while cells.last().is_some_and(|s| s == " ") {
        cells.pop();
    }
}

const MAX_UNDO_HISTORY: usize = 200;

#[derive(Debug, Clone, PartialEq)]
pub struct PageData {
    pub width: f64,
    pub height: f64,
    pub fields: Vec<FormField>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UndoSnapshot {
    pub pages: Vec<PageData>,
    pub current_page: usize,
    pub active_field_id: Option<u64>,
    pub active_cursor: usize,
    pub next_field_id: u64,
}

#[derive(Debug, Clone)]
pub struct DocumentModel {
    pub pdf_path: PathBuf,
    /// Original PDF bytes cached on load so overwriting `pdf_path` and saving again never
    /// double-stamps overlays or fails if the file on disk changes.
    pub source_pdf_bytes: Option<Vec<u8>>,
    pub pages: Vec<PageData>,
    pub current_page: usize,
    pub active_field_id: Option<u64>,
    pub active_cursor: usize,
    pub default_font_index: usize,
    pub default_font_size: Option<f64>,
    pub show_overlay: bool,
    pub next_field_id: u64,
    undo_stack: Vec<UndoSnapshot>,
    redo_stack: Vec<UndoSnapshot>,
}

impl DocumentModel {
    pub fn new(pdf_path: PathBuf, pages: Vec<PageData>) -> Self {
        let mut model = Self {
            pdf_path,
            source_pdf_bytes: None,
            pages,
            current_page: 0,
            active_field_id: None,
            active_cursor: 0,
            default_font_index: 0,
            default_font_size: None,
            show_overlay: true,
            next_field_id: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        };
        for page in &mut model.pages {
            for f in &mut page.fields {
                f.id = model.next_field_id;
                model.next_field_id += 1;
            }
        }
        model
    }

    pub fn with_source_bytes(mut self, bytes: Vec<u8>) -> Self {
        self.source_pdf_bytes = Some(bytes);
        self
    }

    pub fn snapshot(&self) -> UndoSnapshot {
        UndoSnapshot {
            pages: self.pages.clone(),
            current_page: self.current_page,
            active_field_id: self.active_field_id,
            active_cursor: self.active_cursor,
            next_field_id: self.next_field_id,
        }
    }

    pub fn restore_snapshot(&mut self, snap: UndoSnapshot) {
        self.pages = snap.pages;
        self.current_page = snap.current_page.min(self.pages.len().saturating_sub(1));
        self.active_field_id = snap.active_field_id;
        self.active_cursor = snap.active_cursor;
        self.next_field_id = snap.next_field_id;
    }

    pub fn push_undo_snapshot(&mut self, snap: UndoSnapshot) {
        if self.undo_stack.last().is_some_and(|last| *last == snap) {
            return;
        }
        self.undo_stack.push(snap);
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn record_undo(&mut self) {
        let snap = self.snapshot();
        self.push_undo_snapshot(snap);
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        let cur = self.snapshot();
        self.redo_stack.push(cur);
        self.restore_snapshot(prev);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let cur = self.snapshot();
        self.undo_stack.push(cur);
        self.restore_snapshot(next);
        true
    }

    pub fn current_page_data(&self) -> Option<&PageData> {
        self.pages.get(self.current_page)
    }

    pub fn current_page_data_mut(&mut self) -> Option<&mut PageData> {
        self.pages.get_mut(self.current_page)
    }

    pub fn active_field(&self) -> Option<&FormField> {
        let id = self.active_field_id?;
        self.current_page_data()?
            .fields
            .iter()
            .find(|f| f.id == id)
    }

    pub fn active_field_mut(&mut self) -> Option<&mut FormField> {
        let id = self.active_field_id?;
        self.current_page_data_mut()?
            .fields
            .iter_mut()
            .find(|f| f.id == id)
    }

    pub fn add_field(&mut self, page_index: usize, kind: FieldKind, auto_detected: bool) -> u64 {
        let id = self.next_field_id;
        self.next_field_id += 1;
        let font_index = self.default_font_index;
        let font_size = if matches!(kind, FieldKind::Checkbox { .. }) {
            None
        } else {
            self.default_font_size
        };
        if let Some(page) = self.pages.get_mut(page_index) {
            page.fields.push(FormField {
                id,
                page_index,
                kind,
                text: String::new(),
                font_index,
                font_size,
                auto_detected,
            });
            sort_fields_reading_order(&mut page.fields);
        }
        id
    }

    pub fn field_mut(&mut self, field_id: u64) -> Option<&mut FormField> {
        self.current_page_data_mut()?
            .fields
            .iter_mut()
            .find(|f| f.id == field_id)
    }

    pub fn resort_current_page_fields(&mut self) {
        if let Some(page) = self.current_page_data_mut() {
            sort_fields_reading_order(&mut page.fields);
        }
    }

    pub fn remove_active_field(&mut self) -> bool {
        let Some(id) = self.active_field_id else {
            return false;
        };
        self.remove_field_by_id(id)
    }

    pub fn remove_field_by_id(&mut self, id: u64) -> bool {
        if let Some(page) = self.current_page_data_mut() {
            let before = page.fields.len();
            page.fields.retain(|f| f.id != id);
            if page.fields.len() < before {
                if self.active_field_id == Some(id) {
                    self.active_field_id = None;
                    self.active_cursor = 0;
                }
                return true;
            }
        }
        false
    }

    /// Cycle focus to next (`forward == true`) or previous field on the current page.
    pub fn cycle_active_field(&mut self, forward: bool) {
        let Some(page) = self.pages.get(self.current_page) else {
            return;
        };
        if page.fields.is_empty() {
            self.active_field_id = None;
            return;
        }
        let next_idx = match self
            .active_field_id
            .and_then(|id| page.fields.iter().position(|f| f.id == id))
        {
            Some(i) => {
                if forward {
                    (i + 1) % page.fields.len()
                } else {
                    (i + page.fields.len() - 1) % page.fields.len()
                }
            }
            None => {
                if forward {
                    0
                } else {
                    page.fields.len() - 1
                }
            }
        };
        let field = &page.fields[next_idx];
        self.active_field_id = Some(field.id);
        self.active_cursor = match &field.kind {
            FieldKind::Comb { boxes } => field.grapheme_len().min(boxes.len()),
            FieldKind::Line { .. } | FieldKind::FreeText { .. } => field.grapheme_len(),
            FieldKind::Checkbox { .. } => 0,
        };
    }

    pub fn total_detected_fields(&self) -> usize {
        self.pages.iter().map(|p| p.fields.len()).sum()
    }
}

/// Sort fields top-to-bottom (grouping items within 8 pt vertically as one visual row), left-to-right.
pub fn sort_fields_reading_order(fields: &mut [FormField]) {
    if fields.len() <= 1 {
        return;
    }
    fields.sort_by(|a, b| {
        let ra = a.bounding_rect();
        let rb = b.bounding_rect();
        ra.y.total_cmp(&rb.y).then_with(|| ra.x.total_cmp(&rb.x))
    });

    let mut row_start = 0;
    while row_start < fields.len() {
        let row_y = fields[row_start].bounding_rect().y;
        let mut row_end = row_start + 1;
        while row_end < fields.len() && (fields[row_end].bounding_rect().y - row_y) <= 8.0 {
            row_end += 1;
        }
        if row_end - row_start > 1 {
            fields[row_start..row_end].sort_by(|a, b| {
                let ra = a.bounding_rect();
                let rb = b.bounding_rect();
                ra.x.total_cmp(&rb.x).then_with(|| ra.y.total_cmp(&rb.y))
            });
        }
        row_start = row_end;
    }
}
