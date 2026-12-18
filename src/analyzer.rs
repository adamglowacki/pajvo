use std::collections::VecDeque;
use std::path::Path;

use anyhow::Result;
use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::exporter::load_lopdf_document;
use crate::model::{sort_fields_reading_order, FieldKind, FormField, PageData, Rect};
use crate::poppler_ffi::{PopplerDocument, PopplerPage};

#[derive(Debug, Clone, Copy)]
pub struct HSeg {
    pub y: f64,
    pub x0: f64,
    pub x1: f64,
    pub dashed: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct VSeg {
    pub x: f64,
    pub y0: f64,
    pub y1: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct Dot {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Default)]
pub struct PagePrimitives {
    pub rects: Vec<Rect>,
    pub h_segs: Vec<HSeg>,
    pub v_segs: Vec<VSeg>,
    pub dots: Vec<Dot>,
    pub text_dot_lines: Vec<HSeg>,
    pub normal_text_rects: Vec<Rect>,
}

/// Analyze all pages of a PDF file, detecting visual comb (character box) fields and dotted/text lines.
pub fn analyze_pdf(path: &Path, poppler_doc: &PopplerDocument) -> Result<Vec<PageData>> {
    let lopdf_doc = load_lopdf_document(path).ok();
    let lopdf_pages: Vec<ObjectId> = lopdf_doc
        .as_ref()
        .map(|d| d.get_pages().into_values().collect())
        .unwrap_or_default();

    let n_pages = poppler_doc.n_pages();
    let mut pages = Vec::with_capacity(n_pages);

    for page_idx in 0..n_pages {
        let Some(poppler_page) = poppler_doc.page(page_idx) else {
            continue;
        };
        let (width, height) = poppler_page.size();
        let mut prims = PagePrimitives::default();

        // 1. Extract text layout via Poppler (detects dot/underscore runs + printed label regions).
        extract_text_primitives(&poppler_page, &mut prims);

        // 2. Extract vector strokes, rectangles, dashed lines & dots via lopdf content stream.
        if let (Some(doc), Some(&page_id)) = (lopdf_doc.as_ref(), lopdf_pages.get(page_idx)) {
            extract_vector_primitives(doc, page_id, height, &mut prims);
        }

        let mut fields = detect_fields_from_primitives(page_idx, &prims);

        // 3. Raster fallback for scanned / flattened image-only pages when vector analysis finds nothing.
        if fields.is_empty() {
            if let Ok(mut raster_prims) = extract_raster_primitives(&poppler_page) {
                raster_prims.normal_text_rects = prims.normal_text_rects;
                fields = detect_fields_from_primitives(page_idx, &raster_prims);
            }
        }

        pages.push(PageData {
            width,
            height,
            fields,
        });
    }

    Ok(pages)
}

fn is_dot_or_rule_char(ch: char) -> bool {
    matches!(ch, '.' | '·' | '•' | '…' | '_' | '․' | '‥')
}

fn is_checkbox_char(ch: char) -> bool {
    matches!(ch, '☐' | '□' | '▢' | '◻' | '⬜')
}

/// Estimate the actual ink baseline y-coordinate of a dot/rule character from Poppler's
/// font line-box rectangle (whose `bottom()` includes descender space below the dots).
fn dot_char_baseline_y(ch: char, rect: Rect) -> f64 {
    let frac = match ch {
        '_' => 0.88,
        '·' | '•' => 0.56,
        _ => 0.74, // '.', '…', '․', '‥'
    };
    rect.y + rect.height * frac
}

fn extract_text_primitives(page: &PopplerPage, out: &mut PagePrimitives) {
    let layout = page.text_layout();
    let mut dot_boxes: Vec<(Rect, f64)> = Vec::new();

    for (ch, rect) in layout {
        if ch.is_whitespace() || rect.width <= 0.0 || rect.height <= 0.0 {
            continue;
        }
        if is_dot_or_rule_char(ch) {
            dot_boxes.push((rect, dot_char_baseline_y(ch, rect)));
        } else if is_checkbox_char(ch) {
            let side = rect.width.min(rect.height * 0.85);
            if (7.0..=30.0).contains(&side) {
                let cy = rect.y + rect.height * 0.52;
                out.rects.push(Rect::new(
                    rect.center_x() - side * 0.5,
                    cy - side * 0.5,
                    side,
                    side,
                ));
            }
        } else {
            out.normal_text_rects.push(rect);
        }
    }

    // Group dot/underscore characters into horizontal runs using a strict total order on (x, dot_y).
    dot_boxes.sort_by(|a, b| a.0.x.total_cmp(&b.0.x).then_with(|| a.1.total_cmp(&b.1)));

    struct DotBoxRun {
        x0: f64,
        last_right: f64,
        last_y: f64,
        sum_y: f64,
        count: usize,
    }

    let emit_run = |run: &DotBoxRun, out: &mut PagePrimitives| {
        if run.count >= 4 && run.last_right - run.x0 >= 28.0 {
            out.text_dot_lines.push(HSeg {
                y: run.sum_y / run.count as f64,
                x0: run.x0,
                x1: run.last_right,
                dashed: true,
            });
        }
    };

    let mut active: Vec<DotBoxRun> = Vec::new();
    for (b, dot_y) in dot_boxes {
        let mut idx = 0;
        while idx < active.len() {
            if b.x - active[idx].last_right > 12.0 {
                let finished = active.swap_remove(idx);
                emit_run(&finished, out);
            } else {
                idx += 1;
            }
        }

        let best = active
            .iter()
            .enumerate()
            .filter_map(|(i, run)| {
                let dy = (dot_y - run.last_y).abs();
                let gap = b.x - run.last_right;
                if dy <= 3.0 && (-2.0..=12.0).contains(&gap) {
                    Some((i, dy))
                } else {
                    None
                }
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));

        if let Some((i, _)) = best {
            let run = &mut active[i];
            run.last_right = run.last_right.max(b.right());
            run.last_y = dot_y;
            run.sum_y += dot_y;
            run.count += 1;
        } else {
            active.push(DotBoxRun {
                x0: b.x,
                last_right: b.right(),
                last_y: dot_y,
                sum_y: dot_y,
                count: 1,
            });
        }
    }
    for run in active {
        emit_run(&run, out);
    }
}

/// Resolve `/CropBox` or `/MediaBox` for a page, walking `/Parent` if inherited.
pub fn resolve_page_box(doc: &Document, page_id: ObjectId, fallback_h: f64) -> (f64, f64, f64, f64) {
    let mut current = Some(page_id);
    for _ in 0..16 {
        let Some(id) = current else { break };
        let Ok(dict) = doc.get_dictionary(id) else {
            break;
        };
        for key in [b"CropBox".as_slice(), b"MediaBox".as_slice()] {
            if let Ok(obj) = dict.get(key) {
                if let Some(arr) = resolve_array(doc, obj) {
                    if arr.len() >= 4 {
                        let vals: Vec<f64> = arr.iter().filter_map(obj_as_f64).collect();
                        if vals.len() == 4 {
                            return (vals[0], vals[1], vals[2], vals[3]);
                        }
                    }
                }
            }
        }
        current = dict
            .get(b"Parent")
            .ok()
            .and_then(|o| o.as_reference().ok());
    }
    (0.0, 0.0, 595.0, fallback_h)
}

fn resolve_array<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Vec<Object>> {
    match obj {
        Object::Array(a) => Some(a),
        Object::Reference(id) => doc.get_object(*id).ok().and_then(|o| o.as_array().ok()),
        _ => None,
    }
}

fn obj_as_f64(obj: &Object) -> Option<f64> {
    match obj {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(f) => Some(*f as f64),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct GState {
    ctm: [f64; 6],
    dashed: bool,
}

impl Default for GState {
    fn default() -> Self {
        Self {
            ctm: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            dashed: false,
        }
    }
}

fn mul_matrix(m1: [f64; 6], m2: [f64; 6]) -> [f64; 6] {
    // PDF concatenates CTM' = M_new * CTM
    [
        m1[0] * m2[0] + m1[1] * m2[2],
        m1[0] * m2[1] + m1[1] * m2[3],
        m1[2] * m2[0] + m1[3] * m2[2],
        m1[2] * m2[1] + m1[3] * m2[3],
        m1[4] * m2[0] + m1[5] * m2[2] + m2[4],
        m1[4] * m2[1] + m1[5] * m2[3] + m2[5],
    ]
}

fn transform_pt(m: [f64; 6], x: f64, y: f64, box_x0: f64, box_y1: f64) -> (f64, f64) {
    let px = m[0] * x + m[2] * y + m[4];
    let py = m[1] * x + m[3] * y + m[5];
    (px - box_x0, box_y1 - py)
}

#[derive(Clone, Copy)]
enum PathItem {
    Seg((f64, f64), (f64, f64)),
    Rect(Rect),
}

fn extract_vector_primitives(
    doc: &Document,
    page_id: ObjectId,
    fallback_h: f64,
    out: &mut PagePrimitives,
) {
    let (box_x0, _box_y0, _box_x1, box_y1) = resolve_page_box(doc, page_id, fallback_h);
    let Ok(bytes) = doc.get_page_content(page_id) else {
        return;
    };
    let page_resources = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| resolve_dict(doc, d.get(b"Resources").ok()?));

    process_stream_bytes(
        doc,
        &bytes,
        page_resources,
        GState::default(),
        box_x0,
        box_y1,
        0,
        out,
    );
}

fn resolve_dict<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Dictionary> {
    match obj {
        Object::Dictionary(d) => Some(d),
        Object::Reference(id) => doc.get_dictionary(*id).ok(),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn process_stream_bytes(
    doc: &Document,
    bytes: &[u8],
    resources: Option<&Dictionary>,
    initial_state: GState,
    box_x0: f64,
    box_y1: f64,
    depth: usize,
    out: &mut PagePrimitives,
) {
    if depth > 6 {
        return;
    }
    let Ok(content) = Content::decode(bytes) else {
        return;
    };

    let mut stack: Vec<GState> = Vec::new();
    let mut state = initial_state;
    let mut cur_pt: Option<(f64, f64)> = None;
    let mut subpath_start: Option<(f64, f64)> = None;
    let mut path_items: Vec<PathItem> = Vec::new();

    for op in &content.operations {
        match op.operator.as_str() {
            "q" => stack.push(state),
            "Q" => {
                if let Some(prev) = stack.pop() {
                    state = prev;
                }
            }
            "cm" => {
                if op.operands.len() >= 6 {
                    let vals: Vec<f64> = op.operands[..6].iter().filter_map(obj_as_f64).collect();
                    if vals.len() == 6 {
                        let m = [vals[0], vals[1], vals[2], vals[3], vals[4], vals[5]];
                        state.ctm = mul_matrix(m, state.ctm);
                    }
                }
            }
            "d" => {
                if let Some(Object::Array(arr)) = op.operands.first() {
                    state.dashed = !arr.is_empty();
                }
            }
            "m" => {
                if op.operands.len() >= 2 {
                    if let (Some(x), Some(y)) =
                        (obj_as_f64(&op.operands[0]), obj_as_f64(&op.operands[1]))
                    {
                        let p = transform_pt(state.ctm, x, y, box_x0, box_y1);
                        cur_pt = Some(p);
                        subpath_start = Some(p);
                    }
                }
            }
            "l" => {
                if op.operands.len() >= 2 {
                    if let (Some(x), Some(y)) =
                        (obj_as_f64(&op.operands[0]), obj_as_f64(&op.operands[1]))
                    {
                        let p = transform_pt(state.ctm, x, y, box_x0, box_y1);
                        if let Some(prev) = cur_pt {
                            path_items.push(PathItem::Seg(prev, p));
                        }
                        cur_pt = Some(p);
                    }
                }
            }
            "c" => {
                if op.operands.len() >= 6 {
                    if let (Some(x), Some(y)) =
                        (obj_as_f64(&op.operands[4]), obj_as_f64(&op.operands[5]))
                    {
                        let p = transform_pt(state.ctm, x, y, box_x0, box_y1);
                        if let Some(prev) = cur_pt {
                            let dx = (p.0 - prev.0).abs();
                            let dy = (p.1 - prev.1).abs();
                            // Tiny Bezier curves are often circular dots!
                            if dx <= 4.0 && dy <= 4.0 {
                                out.dots.push(Dot {
                                    x: (prev.0 + p.0) * 0.5,
                                    y: (prev.1 + p.1) * 0.5,
                                });
                            }
                        }
                        cur_pt = Some(p);
                    }
                }
            }
            "v" | "y" => {
                if op.operands.len() >= 4 {
                    if let (Some(x), Some(y)) =
                        (obj_as_f64(&op.operands[2]), obj_as_f64(&op.operands[3]))
                    {
                        cur_pt = Some(transform_pt(state.ctm, x, y, box_x0, box_y1));
                    }
                }
            }
            "h" => {
                if let (Some(prev), Some(start)) = (cur_pt, subpath_start) {
                    if (prev.0 - start.0).abs() > 0.1 || (prev.1 - start.1).abs() > 0.1 {
                        path_items.push(PathItem::Seg(prev, start));
                    }
                    cur_pt = Some(start);
                }
            }
            "re" => {
                if op.operands.len() >= 4 {
                    if let (Some(x), Some(y), Some(w), Some(h)) = (
                        obj_as_f64(&op.operands[0]),
                        obj_as_f64(&op.operands[1]),
                        obj_as_f64(&op.operands[2]),
                        obj_as_f64(&op.operands[3]),
                    ) {
                        let p1 = transform_pt(state.ctm, x, y, box_x0, box_y1);
                        let p2 = transform_pt(state.ctm, x + w, y + h, box_x0, box_y1);
                        let rect = Rect::new(
                            p1.0.min(p2.0),
                            p1.1.min(p2.1),
                            (p2.0 - p1.0).abs(),
                            (p2.1 - p1.1).abs(),
                        );
                        path_items.push(PathItem::Rect(rect));
                        cur_pt = Some(p1);
                        subpath_start = Some(p1);
                    }
                }
            }
            "S" | "s" | "B" | "b" | "B*" | "b*" => {
                if matches!(op.operator.as_str(), "s" | "b" | "b*") {
                    if let (Some(prev), Some(start)) = (cur_pt, subpath_start) {
                        if (prev.0 - start.0).abs() > 0.1 || (prev.1 - start.1).abs() > 0.1 {
                            path_items.push(PathItem::Seg(prev, start));
                        }
                    }
                }
                emit_painted_path(&path_items, true, state.dashed, out);
                path_items.clear();
                cur_pt = None;
                subpath_start = None;
            }
            "f" | "F" | "f*" => {
                // PDF dash pattern (`d`) only applies to strokes, never fills.
                emit_painted_path(&path_items, false, false, out);
                path_items.clear();
                cur_pt = None;
                subpath_start = None;
            }
            "n" => {
                path_items.clear();
                cur_pt = None;
                subpath_start = None;
            }
            "Do" => {
                // Recurse into Form XObjects so forms composed via XObjects are also analyzed.
                if let (Some(Object::Name(name)), Some(res)) = (op.operands.first(), resources) {
                    if let Ok(xobjs_obj) = res.get(b"XObject") {
                        if let Some(xobjs) = resolve_dict(doc, xobjs_obj) {
                            if let Ok(xobj_ref) = xobjs.get(name) {
                                if let Ok(xobj_id) = xobj_ref.as_reference() {
                                    if let Ok(Object::Stream(stream)) = doc.get_object(xobj_id) {
                                        let is_form = stream
                                            .dict
                                            .get(b"Subtype")
                                            .ok()
                                            .and_then(|o| o.as_name().ok())
                                            == Some(b"Form".as_slice());
                                        if is_form {
                                            let mut sub_state = state;
                                            if let Ok(m_obj) = stream.dict.get(b"Matrix") {
                                                if let Some(arr) = resolve_array(doc, m_obj) {
                                                    let vals: Vec<f64> = arr
                                                        .iter()
                                                        .filter_map(obj_as_f64)
                                                        .collect();
                                                    if vals.len() == 6 {
                                                        sub_state.ctm = mul_matrix(
                                                            [
                                                                vals[0], vals[1], vals[2], vals[3],
                                                                vals[4], vals[5],
                                                            ],
                                                            sub_state.ctm,
                                                        );
                                                    }
                                                }
                                            }
                                            let sub_res = stream
                                                .dict
                                                .get(b"Resources")
                                                .ok()
                                                .and_then(|o| resolve_dict(doc, o))
                                                .or(resources);
                                            if let Ok(decoded) = stream.decompressed_content() {
                                                process_stream_bytes(
                                                    doc, &decoded, sub_res, sub_state, box_x0,
                                                    box_y1, depth + 1, out,
                                                );
                                            } else {
                                                process_stream_bytes(
                                                    doc,
                                                    &stream.content,
                                                    sub_res,
                                                    sub_state,
                                                    box_x0,
                                                    box_y1,
                                                    depth + 1,
                                                    out,
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn emit_painted_path(
    items: &[PathItem],
    stroked: bool,
    dashed: bool,
    out: &mut PagePrimitives,
) {
    for item in items {
        match *item {
            PathItem::Rect(r) => {
                if r.width <= 4.0 && r.height <= 4.0 {
                    out.dots.push(Dot {
                        x: r.center_x(),
                        y: r.center_y(),
                    });
                } else if r.height <= 2.5 && r.width >= 5.0 {
                    out.h_segs.push(HSeg {
                        y: r.center_y(),
                        x0: r.x,
                        x1: r.right(),
                        dashed,
                    });
                } else if r.width <= 2.5 && r.height >= 5.0 {
                    out.v_segs.push(VSeg {
                        x: r.center_x(),
                        y0: r.y,
                        y1: r.bottom(),
                    });
                } else if stroked {
                    out.rects.push(r);
                    // Also record edges so adjacent combs drawn via mixed strokes/rects connect.
                    out.h_segs.push(HSeg {
                        y: r.y,
                        x0: r.x,
                        x1: r.right(),
                        dashed,
                    });
                    out.h_segs.push(HSeg {
                        y: r.bottom(),
                        x0: r.x,
                        x1: r.right(),
                        dashed,
                    });
                    out.v_segs.push(VSeg {
                        x: r.x,
                        y0: r.y,
                        y1: r.bottom(),
                    });
                    out.v_segs.push(VSeg {
                        x: r.right(),
                        y0: r.y,
                        y1: r.bottom(),
                    });
                }
            }
            PathItem::Seg(p0, p1) => {
                let dx = (p1.0 - p0.0).abs();
                let dy = (p1.1 - p0.1).abs();
                if dx <= 3.5 && dy <= 3.5 {
                    out.dots.push(Dot {
                        x: (p0.0 + p1.0) * 0.5,
                        y: (p0.1 + p1.1) * 0.5,
                    });
                } else if dy <= 1.2 && dx >= 3.5 {
                    out.h_segs.push(HSeg {
                        y: (p0.1 + p1.1) * 0.5,
                        x0: p0.0.min(p1.0),
                        x1: p0.0.max(p1.0),
                        dashed,
                    });
                } else if dx <= 1.2 && dy >= 3.5 {
                    out.v_segs.push(VSeg {
                        x: (p0.0 + p1.0) * 0.5,
                        y0: p0.1.min(p1.1),
                        y1: p0.1.max(p1.1),
                    });
                }
            }
        }
    }
}

/// Core geometric detector shared by both the vector extractor and the raster fallback.
pub fn detect_fields_from_primitives(page_index: usize, prims: &PagePrimitives) -> Vec<FormField> {
    let h_merged = merge_h_segs(&prims.h_segs);
    let v_merged = merge_v_segs(&prims.v_segs);

    // 1. Collect candidate character boxes & checkboxes from explicit rects + intersecting H/V grid segments.
    let mut candidate_boxes: Vec<Rect> = Vec::new();
    for r in &prims.rects {
        if is_char_box_size(*r) || is_checkbox_size(*r) {
            candidate_boxes.push(*r);
        }
    }
    extract_grid_boxes(&h_merged, &v_merged, &mut candidate_boxes);

    // Deduplicate candidate boxes and drop boxes filled with pre-printed text.
    let mut boxes = dedup_rects(candidate_boxes, 2.5);
    boxes.retain(|b| !rect_has_printed_text(*b, &prims.normal_text_rects));

    // 2. Group adjacent boxes on the same row into `CombField`s, keeping standalone square boxes as checkboxes.
    let (mut comb_fields, singleton_boxes) = group_boxes_into_combs(page_index, &boxes);

    // 3. Detect open-top comb fields (`|_|_|_|` and single-cell `|_|`) not already covered by closed boxes.
    let open_combs = detect_open_top_combs(
        page_index,
        &h_merged,
        &v_merged,
        &comb_fields,
        &singleton_boxes,
        &prims.normal_text_rects,
    );
    comb_fields.extend(open_combs);

    let comb_bounds: Vec<Rect> = comb_fields.iter().map(|f| f.bounding_rect()).collect();

    // Standalone empty square boxes not covered by any comb become interactive checkboxes.
    let mut checkbox_fields: Vec<FormField> = Vec::new();
    for rect in singleton_boxes {
        if !is_checkbox_size(rect) {
            continue;
        }
        if comb_bounds
            .iter()
            .any(|cb| cb.expanded(2.0, 2.0).intersects(&rect))
        {
            continue;
        }
        checkbox_fields.push(FormField {
            id: 0,
            page_index,
            kind: FieldKind::Checkbox {
                rect,
                checked: false,
            },
            text: String::new(),
            font_index: 0,
            font_size: None,
            auto_detected: true,
        });
    }

    let mut box_bounds = comb_bounds;
    box_bounds.extend(checkbox_fields.iter().map(|f| f.bounding_rect()));

    // 4. Collect dotted / dashed / text-dot / standalone baseline `LineField` candidates.
    let mut raw_lines: Vec<HSeg> = Vec::new();
    raw_lines.extend(prims.text_dot_lines.iter().copied());
    raw_lines.extend(group_dots_into_lines(&prims.dots));
    for h in &h_merged {
        let len = h.x1 - h.x0;
        if h.dashed && len >= 28.0 {
            raw_lines.push(*h);
        } else if !h.dashed && len >= 48.0 {
            // Standalone solid underline (not attached to tall vertical table/box borders).
            let attached_v = v_merged.iter().any(|v| {
                (v.y1 - v.y0) >= 8.0
                    && ((v.x - h.x0).abs() <= 3.0 || (v.x - h.x1).abs() <= 3.0)
                    && v.y0 <= h.y + 3.0
                    && v.y1 >= h.y - 3.0
            });
            if !attached_v {
                raw_lines.push(*h);
            }
        }
    }

    let merged_lines = merge_h_segs(&raw_lines);
    let mut line_fields: Vec<FormField> = Vec::new();
    for seg in &merged_lines {
        if seg.x1 - seg.x0 < 28.0 {
            continue;
        }
        // Ignore lines overlapping an already-detected comb or checkbox field.
        let probe = Rect::new(seg.x0, seg.y - 4.0, seg.x1 - seg.x0, 8.0);
        if box_bounds
            .iter()
            .any(|cb| cb.expanded(2.0, 2.0).intersects(&probe))
        {
            continue;
        }
        // Reject underlines sitting directly under printed text (headings/labels).
        let text_above_band = Rect::new(
            seg.x0 + 4.0,
            seg.y - 12.0,
            (seg.x1 - seg.x0 - 8.0).max(4.0),
            10.0,
        );
        let covered_w: f64 = prims
            .normal_text_rects
            .iter()
            .filter(|t| t.intersects(&text_above_band))
            .map(|t| t.width)
            .sum();
        if covered_w > (seg.x1 - seg.x0) * 0.28 {
            continue;
        }

        // Estimate available writing height above the line (respecting both printed text and stacked lines).
        let nearest_text_above = prims
            .normal_text_rects
            .iter()
            .filter(|t| t.right() > seg.x0 && t.x < seg.x1 && t.bottom() <= seg.y - 2.0)
            .map(|t| seg.y - t.bottom())
            .fold(18.0_f64, f64::min);
        let nearest_line_above = merged_lines
            .iter()
            .filter(|o| {
                o.x1 > seg.x0 && o.x0 < seg.x1 && o.y < seg.y - 3.0 && (o.x1 - o.x0) >= 28.0
            })
            .map(|o| seg.y - o.y - 1.5)
            .fold(18.0_f64, f64::min);
        let max_height = nearest_text_above.min(nearest_line_above).clamp(9.5, 22.0);

        line_fields.push(FormField {
            id: 0,
            page_index,
            kind: FieldKind::Line {
                x_start: seg.x0,
                x_end: seg.x1,
                baseline_y: seg.y,
                max_height,
            },
            text: String::new(),
            font_index: 0,
            font_size: None,
            auto_detected: true,
        });
    }

    let mut all_fields = comb_fields;
    all_fields.extend(checkbox_fields);
    all_fields.extend(line_fields);
    sort_fields_reading_order(&mut all_fields);
    all_fields
}

fn is_char_box_size(r: Rect) -> bool {
    if !(7.0..=38.0).contains(&r.width) || !(9.0..=42.0).contains(&r.height) {
        return false;
    }
    let ratio = r.width / r.height;
    (0.35..=2.1).contains(&ratio)
}

fn is_checkbox_size(r: Rect) -> bool {
    if !(7.0..=30.0).contains(&r.width) || !(7.0..=30.0).contains(&r.height) {
        return false;
    }
    let ratio = r.width / r.height;
    (0.65..=1.55).contains(&ratio)
}

fn rect_has_printed_text(rect: Rect, text_rects: &[Rect]) -> bool {
    let inner = Rect::new(
        rect.x + 1.5,
        rect.y + 1.5,
        (rect.width - 3.0).max(1.0),
        (rect.height - 3.0).max(1.0),
    );
    text_rects.iter().any(|t| {
        t.width >= 2.0 && t.height >= 4.0 && inner.contains(t.center_x(), t.center_y())
    })
}

fn merge_h_segs(segs: &[HSeg]) -> Vec<HSeg> {
    let mut sorted = segs.to_vec();
    sorted.sort_by(|a, b| {
        a.x0.total_cmp(&b.x0)
            .then_with(|| a.y.total_cmp(&b.y))
            .then_with(|| a.dashed.cmp(&b.dashed))
    });

    struct HAcc {
        y_sum: f64,
        count: usize,
        x0: f64,
        x1: f64,
        dashed: bool,
    }

    impl HAcc {
        fn y(&self) -> f64 {
            self.y_sum / self.count as f64
        }
    }

    let mut active: Vec<HAcc> = Vec::new();
    let mut merged: Vec<HSeg> = Vec::new();

    for s in sorted {
        let mut idx = 0;
        while idx < active.len() {
            if s.x0 > active[idx].x1 + 2.0 {
                let done = active.swap_remove(idx);
                merged.push(HSeg {
                    y: done.y(),
                    x0: done.x0,
                    x1: done.x1,
                    dashed: done.dashed,
                });
            } else {
                idx += 1;
            }
        }

        let best = active
            .iter()
            .enumerate()
            .filter_map(|(i, acc)| {
                if acc.dashed == s.dashed && s.x0 <= acc.x1 + 2.0 {
                    let dy = (acc.y() - s.y).abs();
                    if dy <= 1.5 {
                        return Some((i, dy));
                    }
                }
                None
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));

        if let Some((i, _)) = best {
            let acc = &mut active[i];
            acc.x1 = acc.x1.max(s.x1);
            acc.y_sum += s.y;
            acc.count += 1;
        } else {
            active.push(HAcc {
                y_sum: s.y,
                count: 1,
                x0: s.x0,
                x1: s.x1,
                dashed: s.dashed,
            });
        }
    }

    for done in active {
        merged.push(HSeg {
            y: done.y(),
            x0: done.x0,
            x1: done.x1,
            dashed: done.dashed,
        });
    }

    merged.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x0.total_cmp(&b.x0)));
    merged
}

fn merge_v_segs(segs: &[VSeg]) -> Vec<VSeg> {
    let mut sorted = segs.to_vec();
    sorted.sort_by(|a, b| a.y0.total_cmp(&b.y0).then_with(|| a.x.total_cmp(&b.x)));

    struct VAcc {
        x_sum: f64,
        count: usize,
        y0: f64,
        y1: f64,
    }

    impl VAcc {
        fn x(&self) -> f64 {
            self.x_sum / self.count as f64
        }
    }

    let mut active: Vec<VAcc> = Vec::new();
    let mut merged: Vec<VSeg> = Vec::new();

    for s in sorted {
        let mut idx = 0;
        while idx < active.len() {
            if s.y0 > active[idx].y1 + 2.0 {
                let done = active.swap_remove(idx);
                merged.push(VSeg {
                    x: done.x(),
                    y0: done.y0,
                    y1: done.y1,
                });
            } else {
                idx += 1;
            }
        }

        let best = active
            .iter()
            .enumerate()
            .filter_map(|(i, acc)| {
                if s.y0 <= acc.y1 + 2.0 {
                    let dx = (acc.x() - s.x).abs();
                    if dx <= 1.5 {
                        return Some((i, dx));
                    }
                }
                None
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));

        if let Some((i, _)) = best {
            let acc = &mut active[i];
            acc.y1 = acc.y1.max(s.y1);
            acc.x_sum += s.x;
            acc.count += 1;
        } else {
            active.push(VAcc {
                x_sum: s.x,
                count: 1,
                y0: s.y0,
                y1: s.y1,
            });
        }
    }

    for done in active {
        merged.push(VSeg {
            x: done.x(),
            y0: done.y0,
            y1: done.y1,
        });
    }

    merged.sort_by(|a, b| a.x.total_cmp(&b.x).then_with(|| a.y0.total_cmp(&b.y0)));
    merged
}

fn extract_grid_boxes(h_segs: &[HSeg], v_segs: &[VSeg], out: &mut Vec<Rect>) {
    for i in 0..h_segs.len() {
        let top = h_segs[i];
        if top.dashed {
            continue;
        }
        for bot in &h_segs[i + 1..] {
            if bot.dashed {
                continue;
            }
            let h = bot.y - top.y;
            if h < 7.0 {
                continue;
            }
            if h > 42.0 {
                break;
            }
            let ox0 = top.x0.max(bot.x0);
            let ox1 = top.x1.min(bot.x1);
            if ox1 - ox0 < 7.0 {
                continue;
            }
            // Collect vertical dividers spanning top..bot within [ox0, ox1].
            let mut xs: Vec<f64> = v_segs
                .iter()
                .filter(|v| {
                    v.x >= ox0 - 2.5
                        && v.x <= ox1 + 2.5
                        && v.y0 <= top.y + 2.5
                        && v.y1 >= bot.y - 2.5
                })
                .map(|v| v.x)
                .collect();
            xs.sort_by(f64::total_cmp);
            xs.dedup_by(|a, b| (*a - *b).abs() <= 2.0);

            for pair in xs.windows(2) {
                let w = pair[1] - pair[0];
                let r = Rect::new(pair[0], top.y, w, h);
                if is_char_box_size(r) || is_checkbox_size(r) {
                    out.push(r);
                }
            }
        }
    }
}

fn dedup_rects(rects: Vec<Rect>, tol: f64) -> Vec<Rect> {
    let mut unique: Vec<Rect> = Vec::new();
    for r in rects {
        let dup = unique.iter().any(|u| {
            (u.x - r.x).abs() <= tol
                && (u.y - r.y).abs() <= tol
                && (u.width - r.width).abs() <= tol
                && (u.height - r.height).abs() <= tol
        });
        if !dup {
            unique.push(r);
        }
    }
    unique
}

fn group_boxes_into_combs(page_index: usize, boxes: &[Rect]) -> (Vec<FormField>, Vec<Rect>) {
    let mut sorted = boxes.to_vec();
    sorted.sort_by(|a, b| a.x.total_cmp(&b.x).then_with(|| a.y.total_cmp(&b.y)));

    let mut used = vec![false; sorted.len()];
    let mut fields = Vec::new();
    let mut singletons = Vec::new();

    for i in 0..sorted.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut group = vec![sorted[i]];

        loop {
            let last = *group.last().unwrap();
            let mut best_next: Option<(usize, f64)> = None;
            for j in 0..sorted.len() {
                if used[j] {
                    continue;
                }
                let cand = sorted[j];
                let same_row = (cand.y - last.y).abs() <= 3.5
                    && (cand.height - last.height).abs() <= 4.0
                    && (cand.width - last.width).abs() <= last.width * 0.45 + 2.0;
                if !same_row {
                    continue;
                }
                let gap = cand.x - last.right();
                let max_gap = (last.width * 0.65).max(8.0);
                if gap >= -2.5
                    && gap <= max_gap
                    && (best_next.is_none() || gap < best_next.unwrap().1)
                {
                    best_next = Some((j, gap));
                }
            }
            if let Some((idx, _)) = best_next {
                used[idx] = true;
                group.push(sorted[idx]);
            } else {
                break;
            }
        }

        if group.len() >= 2 {
            fields.push(FormField {
                id: 0,
                page_index,
                kind: FieldKind::Comb { boxes: group },
                text: String::new(),
                font_index: 0,
                font_size: None,
                auto_detected: true,
            });
        } else {
            singletons.push(group[0]);
        }
    }

    (fields, singletons)
}

fn detect_open_top_combs(
    page_index: usize,
    h_segs: &[HSeg],
    v_segs: &[VSeg],
    existing_combs: &[FormField],
    singleton_boxes: &[Rect],
    normal_text_rects: &[Rect],
) -> Vec<FormField> {
    let mut existing_bounds: Vec<Rect> = existing_combs.iter().map(|f| f.bounding_rect()).collect();
    existing_bounds.extend(singleton_boxes.iter().copied());
    let mut fields = Vec::new();

    for h in h_segs {
        if h.dashed || (h.x1 - h.x0) < 7.0 {
            continue;
        }
        let mut ticks: Vec<&VSeg> = v_segs
            .iter()
            .filter(|v| {
                let tick_h = v.y1 - v.y0;
                v.x >= h.x0 - 2.5
                    && v.x <= h.x1 + 2.5
                    && (v.y1 - h.y).abs() <= 2.5
                    && (4.0..=30.0).contains(&tick_h)
            })
            .collect();
        ticks.sort_by(|a, b| a.x.total_cmp(&b.x));
        ticks.dedup_by(|a, b| (a.x - b.x).abs() <= 2.0);

        if ticks.len() < 2 {
            continue;
        }

        let avg_tick_h =
            ticks.iter().map(|t| t.y1 - t.y0).sum::<f64>() / ticks.len() as f64;
        let box_h = (avg_tick_h * 1.45).clamp(14.0, 26.0);

        let mut boxes = Vec::new();
        for pair in ticks.windows(2) {
            let w = pair[1].x - pair[0].x;
            if (7.0..=36.0).contains(&w) {
                boxes.push(Rect::new(pair[0].x, h.y - box_h, w, box_h));
            }
        }

        let valid = if boxes.len() >= 2 {
            (h.x1 - h.x0) >= 24.0
        } else if boxes.len() == 1 && ticks.len() == 2 {
            // Single-cell open-top character box (`|_|`), e.g. single-letter Sex/Gender fields.
            let cell = boxes[0];
            let h0 = ticks[0].y1 - ticks[0].y0;
            let h1 = ticks[1].y1 - ticks[1].y0;
            let ends_match =
                (ticks[0].x - h.x0).abs() <= 2.5 && (ticks[1].x - h.x1).abs() <= 2.5;
            let ticks_match = (h0 - h1).abs() <= 2.5 && h0 >= 6.0 && h1 >= 6.0;
            let top_y = ticks[0].y0.min(ticks[1].y0);
            let has_top_bar = h_segs.iter().any(|other| {
                !other.dashed
                    && (other.y - top_y).abs() <= 2.5
                    && other.x0 <= ticks[0].x + 2.5
                    && other.x1 >= ticks[1].x - 2.5
            });
            ends_match
                && ticks_match
                && !has_top_bar
                && is_char_box_size(cell)
                && !rect_has_printed_text(cell, normal_text_rects)
        } else {
            false
        };

        if valid {
            let comb_rect = boxes
                .iter()
                .copied()
                .reduce(|a, b| a.union(&b))
                .unwrap();
            let already_covered = existing_bounds
                .iter()
                .any(|eb| rects_substantially_overlap(*eb, comb_rect));
            if !already_covered {
                existing_bounds.push(comb_rect);
                fields.push(FormField {
                    id: 0,
                    page_index,
                    kind: FieldKind::Comb { boxes },
                    text: String::new(),
                    font_index: 0,
                    font_size: None,
                    auto_detected: true,
                });
            }
        }
    }
    fields
}

fn rects_substantially_overlap(a: Rect, b: Rect) -> bool {
    let ix0 = a.x.max(b.x);
    let iy0 = a.y.max(b.y);
    let ix1 = a.right().min(b.right());
    let iy1 = a.bottom().min(b.bottom());
    if ix1 <= ix0 || iy1 <= iy0 {
        return false;
    }
    let inter = (ix1 - ix0) * (iy1 - iy0);
    let min_area = (a.width * a.height).min(b.width * b.height).max(1e-6);
    inter / min_area >= 0.25
}

fn group_dots_into_lines(dots: &[Dot]) -> Vec<HSeg> {
    if dots.len() < 5 {
        return Vec::new();
    }
    let mut sorted = dots.to_vec();
    sorted.sort_by(|a, b| a.x.total_cmp(&b.x).then_with(|| a.y.total_cmp(&b.y)));

    struct DotRun {
        x0: f64,
        last_x: f64,
        last_y: f64,
        sum_y: f64,
        count: usize,
    }

    let emit_run = |run: &DotRun, lines: &mut Vec<HSeg>| {
        if run.count >= 5 && run.last_x - run.x0 >= 28.0 {
            lines.push(HSeg {
                y: run.sum_y / run.count as f64,
                x0: run.x0,
                x1: run.last_x,
                dashed: true,
            });
        }
    };

    let mut active: Vec<DotRun> = Vec::new();
    let mut lines = Vec::new();

    for d in sorted {
        let mut idx = 0;
        while idx < active.len() {
            if d.x - active[idx].last_x > 14.0 {
                let finished = active.swap_remove(idx);
                emit_run(&finished, &mut lines);
            } else {
                idx += 1;
            }
        }

        let best = active
            .iter()
            .enumerate()
            .filter_map(|(i, run)| {
                let dx = d.x - run.last_x;
                let dy = (d.y - run.last_y).abs();
                if dy <= 2.0 && (1.5..=14.0).contains(&dx) {
                    Some((i, dy))
                } else {
                    None
                }
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));

        if let Some((i, _)) = best {
            let run = &mut active[i];
            run.last_x = d.x;
            run.last_y = d.y;
            run.sum_y += d.y;
            run.count += 1;
        } else {
            active.push(DotRun {
                x0: d.x,
                last_x: d.x,
                last_y: d.y,
                sum_y: d.y,
                count: 1,
            });
        }
    }

    for run in active {
        emit_run(&run, &mut lines);
    }
    lines
}

/// Raster fallback for scanned/flattened PDFs: renders at 150 DPI and extracts horizontal/vertical
/// line segments and small dot components using pure Rust.
fn extract_raster_primitives(page: &PopplerPage) -> Result<PagePrimitives> {
    let dpi = 150.0;
    let px_to_pt = 72.0 / dpi;
    let (w, h, gray) = page.render_grayscale(dpi)?;
    let dark: Vec<bool> = gray.iter().map(|&v| v < 185).collect();

    let mut prims = PagePrimitives::default();

    // Horizontal run-length line extraction.
    let min_h_run = (14.0 / px_to_pt) as usize;
    for y in 0..h {
        let mut x = 0;
        while x < w {
            if dark[y * w + x] {
                let start = x;
                while x < w && dark[y * w + x] {
                    x += 1;
                }
                if x - start >= min_h_run {
                    prims.h_segs.push(HSeg {
                        y: y as f64 * px_to_pt,
                        x0: start as f64 * px_to_pt,
                        x1: x as f64 * px_to_pt,
                        dashed: false,
                    });
                }
            } else {
                x += 1;
            }
        }
    }

    // Vertical run-length line extraction.
    let min_v_run = (8.0 / px_to_pt) as usize;
    for x in 0..w {
        let mut y = 0;
        while y < h {
            if dark[y * w + x] {
                let start = y;
                while y < h && dark[y * w + x] {
                    y += 1;
                }
                if y - start >= min_v_run {
                    prims.v_segs.push(VSeg {
                        x: x as f64 * px_to_pt,
                        y0: start as f64 * px_to_pt,
                        y1: y as f64 * px_to_pt,
                    });
                }
            } else {
                y += 1;
            }
        }
    }

    // Connected-component dot extraction for dotted lines in scanned forms.
    let mut visited = vec![false; w * h];
    let mut queue = VecDeque::new();
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            if !dark[idx] || visited[idx] {
                continue;
            }
            visited[idx] = true;
            queue.clear();
            queue.push_back((x, y));
            let (mut min_x, mut max_x, mut min_y, mut max_y) = (x, x, y, y);
            let mut count = 0usize;

            while let Some((cx, cy)) = queue.pop_front() {
                count += 1;
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);
                if count > 40 {
                    // Too large to be a dot; still mark neighbors quickly up to a cap.
                    continue;
                }
                for (nx, ny) in [
                    (cx.wrapping_sub(1), cy),
                    (cx + 1, cy),
                    (cx, cy.wrapping_sub(1)),
                    (cx, cy + 1),
                ] {
                    if nx < w && ny < h {
                        let nidx = ny * w + nx;
                        if dark[nidx] && !visited[nidx] {
                            visited[nidx] = true;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            let bw = max_x - min_x + 1;
            let bh = max_y - min_y + 1;
            if count <= 30 && (1..=6).contains(&bw) && (1..=6).contains(&bh) {
                prims.dots.push(Dot {
                    x: ((min_x + max_x) as f64 * 0.5) * px_to_pt,
                    y: ((min_y + max_y) as f64 * 0.5) * px_to_pt,
                });
            }
        }
    }

    Ok(prims)
}
