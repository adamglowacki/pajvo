use pango::FontDescription;
use unicode_segmentation::UnicodeSegmentation;

use crate::fonts::get_font;
use crate::model::{FieldKind, FormField, Rect};

pub const MIN_FONT_SIZE: f64 = 4.0;
pub const MAX_FONT_SIZE: f64 = 36.0;

/// Return the base font size in PDF points for a field (either the user's explicit size
/// or the automatic default computed from field geometry).
pub fn field_base_font_size(field: &FormField) -> f64 {
    if let Some(sz) = field.font_size {
        return sz.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
    }
    match &field.kind {
        FieldKind::Comb { boxes } => comb_base_font_size(boxes),
        FieldKind::Line { max_height, .. } => (max_height * 0.72).clamp(8.0, 14.0),
        FieldKind::FreeText { font_size, .. } => font_size.clamp(6.0, 28.0),
        FieldKind::Checkbox { .. } => 11.0,
    }
}

/// Computed placement for a single rendered glyph inside a comb rectangle.
#[derive(Debug, Clone, Copy)]
pub struct GlyphPlacement {
    pub font_size_pt: f64,
    pub draw_x: f64,
    pub draw_y: f64,
    /// Resulting ink bounding box in PDF points after positioning at `(draw_x, draw_y)`.
    pub ink_rect: Rect,
    /// Safe inner bounds of the cell rectangle that `ink_rect` is guaranteed to fit inside.
    pub safe_rect: Rect,
}

/// Safe padded inner rectangle inside a character box so glyphs never touch box borders.
pub fn safe_inner_rect(cell: Rect) -> Rect {
    let pad_x = (cell.width * 0.13).clamp(1.2, 4.0);
    let pad_y = (cell.height * 0.13).clamp(1.2, 4.0);
    let safe_w = (cell.width - 2.0 * pad_x).max((cell.width * 0.5).max(1.0));
    let safe_h = (cell.height - 2.0 * pad_y).max((cell.height * 0.5).max(1.0));
    Rect::new(
        cell.x + (cell.width - safe_w) * 0.5,
        cell.y + (cell.height - safe_h) * 0.5,
        safe_w,
        safe_h,
    )
}

fn make_layout(cr: &cairo::Context, family: &str, size_pt: f64, text: &str) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(family);
    // Use absolute size so 1 unit == 1 PDF point regardless of monitor DPI.
    desc.set_absolute_size(size_pt * pango::SCALE as f64);
    layout.set_font_description(Some(&desc));
    layout.set_text(text);
    layout
}

fn measure_ink_and_baseline(layout: &pango::Layout) -> (Rect, f64) {
    let (ink, _logical) = layout.extents();
    let scale = pango::SCALE as f64;
    let ink_rect = Rect::new(
        ink.x() as f64 / scale,
        ink.y() as f64 / scale,
        ink.width() as f64 / scale,
        ink.height() as f64 / scale,
    );
    let baseline = layout.baseline() as f64 / scale;
    (ink_rect, baseline)
}

/// Compute a consistent baseline font size for all cells in a comb field.
pub fn comb_base_font_size(boxes: &[Rect]) -> f64 {
    if boxes.is_empty() {
        return 11.0;
    }
    let min_safe_h = boxes
        .iter()
        .map(|b| safe_inner_rect(*b).height)
        .fold(f64::INFINITY, f64::min);
    let min_safe_w = boxes
        .iter()
        .map(|b| safe_inner_rect(*b).width)
        .fold(f64::INFINITY, f64::min);
    (min_safe_h * 0.90).min(min_safe_w * 1.25).clamp(4.5, 28.0)
}

/// Compute the exact placement of a single grapheme inside `cell`, ensuring its ink bounding box
/// stays strictly inside `safe_inner_rect(cell)` while aligning to a shared cap-height baseline.
pub fn compute_glyph_placement(
    cr: &cairo::Context,
    cell: Rect,
    grapheme: &str,
    family: &str,
    base_size_pt: f64,
    ref_cap_height: f64,
) -> GlyphPlacement {
    let safe = safe_inner_rect(cell);
    let mut size_pt = base_size_pt;

    // Measure & iteratively scale down if the glyph's ink extents exceed the safe inner rect
    // (e.g. wide 'W'/'M' or tall diacritics like 'Á', 'Č', 'ğ').
    let (mut ink, mut baseline) = {
        let layout = make_layout(cr, family, size_pt, grapheme);
        measure_ink_and_baseline(&layout)
    };

    for _ in 0..3 {
        let over_w = ink.width > safe.width && ink.width > 0.0;
        let over_h = ink.height > safe.height && ink.height > 0.0;
        if !over_w && !over_h {
            break;
        }
        let scale_w = if ink.width > 0.0 {
            safe.width / ink.width
        } else {
            1.0
        };
        let scale_h = if ink.height > 0.0 {
            safe.height / ink.height
        } else {
            1.0
        };
        let factor = scale_w.min(scale_h) * 0.96;
        size_pt = (size_pt * factor).max(3.0);
        let layout = make_layout(cr, family, size_pt, grapheme);
        let measured = measure_ink_and_baseline(&layout);
        ink = measured.0;
        baseline = measured.1;
    }

    // Center horizontally by *ink* center (not logical advance width).
    let mut draw_x = cell.center_x() - (ink.x + ink.width * 0.5);

    // Align vertically to a uniform cap-height baseline across the comb.
    let target_baseline_y = cell.center_y() + ref_cap_height * 0.5;
    let mut draw_y = target_baseline_y - baseline;

    // Clamp ink rectangle strictly within the safe inner rectangle so tall diacritics or
    // descenders never cross the cell borders.
    let ink_left = draw_x + ink.x;
    let ink_right = ink_left + ink.width;
    if ink_left < safe.x {
        draw_x += safe.x - ink_left;
    } else if ink_right > safe.right() {
        draw_x -= ink_right - safe.right();
    }

    let ink_top = draw_y + ink.y;
    let ink_bottom = ink_top + ink.height;
    if ink_top < safe.y {
        draw_y += safe.y - ink_top;
    } else if ink_bottom > safe.bottom() {
        draw_y -= ink_bottom - safe.bottom();
    }

    let final_ink = Rect::new(draw_x + ink.x, draw_y + ink.y, ink.width, ink.height);

    GlyphPlacement {
        font_size_pt: size_pt,
        draw_x,
        draw_y,
        ink_rect: final_ink,
        safe_rect: safe,
    }
}

/// Render a filled `FormField`'s text or checkbox crossmark onto `cr` (in PDF point coordinates).
/// Used identically for both the GTK preview canvas and non-destructive PDF export.
pub fn render_field_text(
    cr: &cairo::Context,
    field: &FormField,
    color: (f64, f64, f64),
) -> Vec<GlyphPlacement> {
    if !field.has_content() {
        return Vec::new();
    }

    let font = get_font(field.font_index);
    cr.set_source_rgb(color.0, color.1, color.2);

    match &field.kind {
        FieldKind::Comb { boxes } => {
            let base_size = field_base_font_size(field);
            let ref_layout = make_layout(cr, font.pango_family, base_size, "H");
            let (ref_ink, _) = measure_ink_and_baseline(&ref_layout);
            let ref_cap_height = if ref_ink.height > 0.5 {
                ref_ink.height
            } else {
                base_size * 0.72
            };

            let mut placements = Vec::new();
            for (cell, grapheme) in boxes.iter().zip(field.text.graphemes(true)) {
                if grapheme.trim().is_empty() {
                    continue;
                }
                let p = compute_glyph_placement(
                    cr,
                    *cell,
                    grapheme,
                    font.pango_family,
                    base_size,
                    ref_cap_height,
                );
                let layout = make_layout(cr, font.pango_family, p.font_size_pt, grapheme);
                cr.move_to(p.draw_x, p.draw_y);
                pangocairo::functions::show_layout(cr, &layout);
                placements.push(p);
            }
            placements
        }
        FieldKind::Line {
            x_start,
            x_end,
            baseline_y,
            ..
        } => {
            let avail_w = (x_end - x_start - 4.0).max(10.0);
            let mut size_pt = field_base_font_size(field);
            let mut layout = make_layout(cr, font.pango_family, size_pt, &field.text);
            if field.font_size.is_none() {
                let (_, logical) = layout.extents();
                let text_w = logical.width() as f64 / pango::SCALE as f64;
                if text_w > avail_w && text_w > 0.0 {
                    size_pt = (size_pt * (avail_w / text_w) * 0.98).max(4.5);
                    layout = make_layout(cr, font.pango_family, size_pt, &field.text);
                }
            }
            let baseline = layout.baseline() as f64 / pango::SCALE as f64;
            // Sit cleanly above dotted/solid line so text does not overlap the dots.
            let draw_x = x_start + 2.0;
            let draw_y = baseline_y - 2.0 - baseline;
            cr.move_to(draw_x, draw_y);
            pangocairo::functions::show_layout(cr, &layout);
            Vec::new()
        }
        FieldKind::FreeText {
            x,
            baseline_y,
            max_width,
            ..
        } => {
            let mut size_pt = field_base_font_size(field);
            let mut layout = make_layout(cr, font.pango_family, size_pt, &field.text);
            if field.font_size.is_none() {
                let (_, logical) = layout.extents();
                let text_w = logical.width() as f64 / pango::SCALE as f64;
                if *max_width > 20.0 && text_w > *max_width {
                    size_pt = (size_pt * (*max_width / text_w) * 0.98).max(4.5);
                    layout = make_layout(cr, font.pango_family, size_pt, &field.text);
                }
            }
            let baseline = layout.baseline() as f64 / pango::SCALE as f64;
            cr.move_to(*x, baseline_y - baseline);
            pangocairo::functions::show_layout(cr, &layout);
            Vec::new()
        }
        FieldKind::Checkbox { rect, checked } => {
            if *checked {
                let min_dim = rect.width.min(rect.height);
                let pad_x = (rect.width * 0.20).clamp(1.8, 5.0);
                let pad_y = (rect.height * 0.20).clamp(1.8, 5.0);
                let x0 = (rect.x + pad_x).min(rect.center_x());
                let x1 = (rect.right() - pad_x).max(rect.center_x());
                let y0 = (rect.y + pad_y).min(rect.center_y());
                let y1 = (rect.bottom() - pad_y).max(rect.center_y());
                let stroke_w = (min_dim * 0.12).clamp(1.1, 2.8);

                let _ = cr.save();
                cr.set_source_rgb(color.0, color.1, color.2);
                cr.set_line_width(stroke_w);
                cr.set_line_cap(cairo::LineCap::Round);
                cr.move_to(x0, y0);
                cr.line_to(x1, y1);
                cr.move_to(x1, y0);
                cr.line_to(x0, y1);
                let _ = cr.stroke();
                let _ = cr.restore();
            }
            Vec::new()
        }
    }
}

/// Helper to measure caret x-offset in a `Line` or `FreeText` field at `grapheme_cursor`.
pub fn line_cursor_x(cr: &cairo::Context, field: &FormField, grapheme_cursor: usize) -> f64 {
    let font = get_font(field.font_index);
    let prefix: String = field.text.graphemes(true).take(grapheme_cursor).collect();
    match &field.kind {
        FieldKind::Line {
            x_start,
            x_end,
            ..
        } => {
            let avail_w = (x_end - x_start - 4.0).max(10.0);
            let mut size_pt = field_base_font_size(field);
            if field.font_size.is_none() {
                let full_layout = make_layout(cr, font.pango_family, size_pt, &field.text);
                let (_, full_logical) = full_layout.extents();
                let full_w = full_logical.width() as f64 / pango::SCALE as f64;
                if full_w > avail_w && full_w > 0.0 {
                    size_pt = (size_pt * (avail_w / full_w) * 0.98).max(4.5);
                }
            }
            let prefix_layout = make_layout(cr, font.pango_family, size_pt, &prefix);
            let (_, pref_logical) = prefix_layout.extents();
            x_start + 2.0 + pref_logical.width() as f64 / pango::SCALE as f64
        }
        FieldKind::FreeText {
            x,
            max_width,
            ..
        } => {
            let mut size_pt = field_base_font_size(field);
            if field.font_size.is_none() {
                let full_layout = make_layout(cr, font.pango_family, size_pt, &field.text);
                let (_, full_logical) = full_layout.extents();
                let full_w = full_logical.width() as f64 / pango::SCALE as f64;
                if *max_width > 20.0 && full_w > *max_width {
                    size_pt = (size_pt * (*max_width / full_w) * 0.98).max(4.5);
                }
            }
            let prefix_layout = make_layout(cr, font.pango_family, size_pt, &prefix);
            let (_, pref_logical) = prefix_layout.extents();
            x + pref_logical.width() as f64 / pango::SCALE as f64
        }
        FieldKind::Comb { .. } | FieldKind::Checkbox { .. } => 0.0,
    }
}
