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
}

#[derive(Debug, Clone, PartialEq)]
pub struct FormField {
    pub id: u64,
    pub page_index: usize,
    pub kind: FieldKind,
    pub text: String,
    pub font_index: usize,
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
            } => Rect::new(*x, baseline_y - font_size * 1.15, *max_width, font_size * 1.45),
        }
    }

    /// Hit test in PDF coordinates.
    /// Returns `Some(cell_or_cursor_hint)`:
    /// - For `Comb`, returns `Some(cell_idx)`
    /// - For `Line` / `FreeText`, returns `Some(end_grapheme_index)`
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
        }
    }

    pub fn grapheme_len(&self) -> usize {
        self.text.graphemes(true).count()
    }

    pub fn max_cursor(&self) -> usize {
        match &self.kind {
            FieldKind::Comb { boxes } => boxes.len(),
            FieldKind::Line { .. } | FieldKind::FreeText { .. } => self.grapheme_len(),
        }
    }

    /// Insert text (single typed char or pasted string) at `cursor`, returning the updated cursor.
    pub fn insert_text(&mut self, cursor: usize, input: &str) -> usize {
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
        }
    }

    /// Backspace at `cursor`, returning the updated cursor.
    pub fn backspace(&mut self, cursor: usize) -> usize {
        match &self.kind {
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
        match &self.kind {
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
            FieldKind::Comb { boxes } => format!("Character boxes ({} cells)", boxes.len()),
            FieldKind::Line { .. } => "Text line".to_string(),
            FieldKind::FreeText { .. } => "Free text".to_string(),
        }
    }
}

fn trim_trailing_spaces(cells: &mut Vec<String>) {
    while cells.last().is_some_and(|s| s == " ") {
        cells.pop();
    }
}

#[derive(Debug, Clone)]
pub struct PageData {
    pub width: f64,
    pub height: f64,
    pub fields: Vec<FormField>,
}

#[derive(Debug, Clone)]
pub struct DocumentModel {
    pub pdf_path: PathBuf,
    pub pages: Vec<PageData>,
    pub current_page: usize,
    pub active_field_id: Option<u64>,
    pub active_cursor: usize,
    pub default_font_index: usize,
    pub show_overlay: bool,
    pub next_field_id: u64,
}

impl DocumentModel {
    pub fn new(pdf_path: PathBuf, pages: Vec<PageData>) -> Self {
        let mut model = Self {
            pdf_path,
            pages,
            current_page: 0,
            active_field_id: None,
            active_cursor: 0,
            default_font_index: 0,
            show_overlay: true,
            next_field_id: 1,
        };
        for page in &mut model.pages {
            for f in &mut page.fields {
                f.id = model.next_field_id;
                model.next_field_id += 1;
            }
        }
        model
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
        if let Some(page) = self.pages.get_mut(page_index) {
            page.fields.push(FormField {
                id,
                page_index,
                kind,
                text: String::new(),
                font_index,
                auto_detected,
            });
            sort_fields_reading_order(&mut page.fields);
        }
        id
    }

    pub fn remove_active_field(&mut self) -> bool {
        let Some(id) = self.active_field_id else {
            return false;
        };
        if let Some(page) = self.current_page_data_mut() {
            let before = page.fields.len();
            page.fields.retain(|f| f.id != id);
            if page.fields.len() < before {
                self.active_field_id = None;
                self.active_cursor = 0;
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
