use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{anyhow, Context, Result};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

use crate::analyzer::resolve_page_box;
use crate::model::{DocumentModel, PageData};
use crate::text_fit::render_field_text;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Load a PDF document with `lopdf`, recovering cleanly from stale `/Prev` or `/XRefStm`
/// pointers in the final trailer/XRef dictionary (e.g. PDFs exported from linearized sources).
pub fn load_lopdf_document(path: &Path) -> Result<Document> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("Failed to read PDF {}", path.display()))?;
    load_lopdf_document_from_bytes(&bytes)
        .with_context(|| format!("Failed to load original PDF {}", path.display()))
}

pub fn load_lopdf_document_from_bytes(bytes: &[u8]) -> Result<Document> {
    match Document::load_mem(bytes) {
        Ok(doc) => Ok(doc),
        Err(orig_err) => {
            if let Some(patched) = strip_stale_prev_in_final_xref(bytes) {
                if let Ok(doc) = Document::load_mem(&patched) {
                    return Ok(doc);
                }
            }
            Err(orig_err.into())
        }
    }
}

/// Blank out `/Prev <offset>` and `/XRefStm <offset>` inside the final XRef/trailer dictionary
/// using equal-length ASCII spaces so all byte offsets in the PDF remain untouched.
fn strip_stale_prev_in_final_xref(bytes: &[u8]) -> Option<Vec<u8>> {
    let tail_start = bytes.len().saturating_sub(2048);
    let tail = &bytes[tail_start..];
    let marker = b"startxref";
    let rel_pos = tail
        .windows(marker.len())
        .rposition(|w| w == marker)?;
    let startxref_abs = tail_start + rel_pos;

    // Parse the byte offset after `startxref`.
    let after_marker = &bytes[startxref_abs + marker.len()..];
    let digits_start = after_marker
        .iter()
        .position(|b| b.is_ascii_digit())?;
    let digits_end = after_marker[digits_start..]
        .iter()
        .position(|b| !b.is_ascii_digit())
        .map(|i| digits_start + i)
        .unwrap_or(after_marker.len());
    let offset_str = std::str::from_utf8(&after_marker[digits_start..digits_end]).ok()?;
    let xref_offset: usize = offset_str.parse().ok()?;
    if xref_offset >= startxref_abs {
        return None;
    }

    // Search only the dictionary region of the final XRef stream or trailer before `stream` / `startxref`.
    let region_end = bytes[xref_offset..startxref_abs]
        .windows(6)
        .position(|w| w == b"stream")
        .map(|p| xref_offset + p)
        .unwrap_or(startxref_abs);

    let mut patched = bytes.to_vec();
    let mut changed = false;

    for key in [b"/Prev".as_slice(), b"/XRefStm".as_slice()] {
        let mut i = xref_offset;
        while i + key.len() < region_end {
            if &patched[i..i + key.len()] == key {
                let mut j = i + key.len();
                // Ensure key is followed by delimiter/whitespace, not a longer name like `/Preview`.
                if j < region_end && patched[j].is_ascii_alphabetic() {
                    i += 1;
                    continue;
                }
                while j < region_end && patched[j].is_ascii_whitespace() {
                    j += 1;
                }
                let num_start = j;
                while j < region_end && patched[j].is_ascii_digit() {
                    j += 1;
                }
                if j > num_start {
                    for b in &mut patched[i..j] {
                        *b = b' ';
                    }
                    changed = true;
                    i = j;
                    continue;
                }
            }
            i += 1;
        }
    }

    if changed {
        Some(patched)
    } else {
        None
    }
}

/// Non-destructively export the filled PDF by rendering only the user's text layer with PangoCairo
/// (embedding exact font subsets) and stamping each overlay page onto the original PDF as a Form XObject.
pub fn export_filled_pdf(model: &DocumentModel, output_path: &Path) -> Result<()> {
    let mut orig_doc = if let Some(bytes) = model.source_pdf_bytes.as_deref() {
        load_lopdf_document_from_bytes(bytes).with_context(|| {
            format!(
                "Failed to load original PDF {}",
                model.pdf_path.display()
            )
        })?
    } else {
        load_lopdf_document(&model.pdf_path)?
    };

    let page_ids: Vec<ObjectId> = orig_doc.get_pages().into_values().collect();

    for (page_idx, page_data) in model.pages.iter().enumerate() {
        let has_content = page_data.fields.iter().any(|f| f.has_content());
        if !has_content {
            continue;
        }
        let Some(&orig_page_id) = page_ids.get(page_idx) else {
            continue;
        };

        let overlay_bytes = render_overlay_pdf_page(page_data)?;
        let overlay_doc = Document::load_mem(&overlay_bytes)
            .context("Failed to parse Cairo overlay PDF stream")?;
        stamp_overlay_onto_page(&mut orig_doc, orig_page_id, &overlay_doc, page_data)?;
    }

    // Strip stale incremental xref chain keys so lopdf writes a self-contained xref table/stream.
    orig_doc.trailer.remove(b"Prev");
    orig_doc.trailer.remove(b"XRefStm");

    // Write atomically via a temporary file in the destination directory so overwriting
    // the currently open PDF never truncates or corrupts it on failure.
    let parent_dir = output_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let tmp_name = format!(
        ".pajvo-export-{}-{}.tmp.pdf",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let tmp_path = parent_dir.join(tmp_name);

    let save_res = orig_doc
        .save(&tmp_path)
        .with_context(|| format!("Failed to save filled PDF to {}", output_path.display()));
    if let Err(err) = save_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = std::fs::rename(&tmp_path, output_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err)
            .with_context(|| format!("Failed to write filled PDF to {}", output_path.display()));
    }

    Ok(())
}

fn render_overlay_pdf_page(page: &PageData) -> Result<Vec<u8>> {
    let surface = cairo::PdfSurface::for_stream(page.width, page.height, Vec::<u8>::new())
        .map_err(|e| anyhow!("Failed to create Cairo PdfSurface: {}", e))?;
    {
        let cr = cairo::Context::new(&surface)
            .map_err(|e| anyhow!("Failed to create Cairo Context for PDF overlay: {}", e))?;
        for field in &page.fields {
            if field.has_content() {
                render_field_text(&cr, field, (0.0, 0.0, 0.0));
            }
        }
        cr.show_page()
            .map_err(|e| anyhow!("Cairo show_page failed: {}", e))?;
    }
    let stream_box = surface
        .finish_output_stream()
        .map_err(|e| anyhow!("Failed to finish Cairo PDF stream: {:?}", e))?;
    let bytes = stream_box
        .downcast::<Vec<u8>>()
        .map_err(|_| anyhow!("Unexpected Cairo output stream type"))?;
    Ok(*bytes)
}

fn stamp_overlay_onto_page(
    orig_doc: &mut Document,
    orig_page_id: ObjectId,
    overlay_doc: &Document,
    page_data: &PageData,
) -> Result<()> {
    let overlay_page_id = *overlay_doc
        .get_pages()
        .values()
        .next()
        .ok_or_else(|| anyhow!("Overlay PDF has no pages"))?;

    let overlay_content = overlay_doc
        .get_page_content(overlay_page_id)
        .context("Failed to read overlay PDF content stream")?;

    // Deep-copy the overlay page's Resources (including embedded subsetted fonts) into orig_doc.
    let mut id_map: HashMap<ObjectId, ObjectId> = HashMap::new();
    let overlay_page_dict = overlay_doc.get_dictionary(overlay_page_id)?;
    let overlay_resources = if let Ok(res_obj) = overlay_page_dict.get(b"Resources") {
        clone_object_into(overlay_doc, orig_doc, res_obj, &mut id_map)?
    } else {
        Object::Dictionary(Dictionary::new())
    };

    // Build Form XObject representing the text overlay.
    let mut form_dict = Dictionary::new();
    form_dict.set("Type", Object::Name(b"XObject".to_vec()));
    form_dict.set("Subtype", Object::Name(b"Form".to_vec()));
    form_dict.set("FormType", Object::Integer(1));
    form_dict.set(
        "BBox",
        Object::Array(vec![
            Object::Real(0.0),
            Object::Real(0.0),
            Object::Real(page_data.width as f32),
            Object::Real(page_data.height as f32),
        ]),
    );
    form_dict.set("Resources", overlay_resources);
    let mut form_stream = Stream::new(form_dict, overlay_content);
    let _ = form_stream.compress();
    let form_id = orig_doc.add_object(Object::Stream(form_stream));

    // Attach Form XObject under a unique name in the original page's /Resources /XObject dict
    // so re-filling a PDF previously exported by Pajvo preserves all earlier overlays.
    let xobj_name = attach_xobject_to_page(orig_doc, orig_page_id, form_id)?;
    let xobj_name_str = String::from_utf8_lossy(&xobj_name);

    // Wrap original page content in `q ... Q` and draw our Form XObject on top.
    let (box_x0, box_y0, _, _) = resolve_page_box(orig_doc, orig_page_id, page_data.height);
    let prefix_id = orig_doc.add_object(Object::Stream(Stream::new(
        Dictionary::new(),
        b"q\n".to_vec(),
    )));
    let suffix_cmd = format!(
        "\nQ\nq 1 0 0 1 {:.4} {:.4} cm /{} Do Q\n",
        box_x0, box_y0, xobj_name_str
    );
    let suffix_id = orig_doc.add_object(Object::Stream(Stream::new(
        Dictionary::new(),
        suffix_cmd.into_bytes(),
    )));

    let existing_contents = orig_doc
        .get_dictionary(orig_page_id)?
        .get(b"Contents")
        .ok()
        .cloned();

    let mut new_contents: Vec<Object> = vec![Object::Reference(prefix_id)];
    match existing_contents {
        Some(Object::Reference(id)) => {
            if let Ok(Object::Array(arr)) = orig_doc.get_object(id).cloned() {
                new_contents.extend(arr);
            } else {
                new_contents.push(Object::Reference(id));
            }
        }
        Some(Object::Array(arr)) => {
            new_contents.extend(arr);
        }
        _ => {}
    }
    new_contents.push(Object::Reference(suffix_id));

    if let Ok(page_dict) = orig_doc.get_dictionary_mut(orig_page_id) {
        page_dict.set("Contents", Object::Array(new_contents));
    }

    Ok(())
}

fn attach_xobject_to_page(
    doc: &mut Document,
    page_id: ObjectId,
    xobj_id: ObjectId,
) -> Result<Vec<u8>> {
    // Resolve existing /Resources (may be inline dict, indirect reference, or inherited).
    let existing_res = doc
        .get_dictionary(page_id)?
        .get(b"Resources")
        .ok()
        .cloned();

    let mut res_dict = match existing_res {
        Some(Object::Dictionary(d)) => d,
        Some(Object::Reference(id)) => doc.get_dictionary(id).cloned().unwrap_or_default(),
        _ => Dictionary::new(),
    };

    let existing_xobj = res_dict.get(b"XObject").ok().cloned();
    let mut xobj_dict = match existing_xobj {
        Some(Object::Dictionary(d)) => d,
        Some(Object::Reference(id)) => doc.get_dictionary(id).cloned().unwrap_or_default(),
        _ => Dictionary::new(),
    };

    let mut name = b"PajvoOverlay".to_vec();
    let mut suffix = 1usize;
    while xobj_dict.has(name.as_slice()) {
        name = format!("PajvoOverlay{}", suffix).into_bytes();
        suffix += 1;
    }

    xobj_dict.set(name.clone(), Object::Reference(xobj_id));
    res_dict.set("XObject", Object::Dictionary(xobj_dict));

    if let Ok(page_dict) = doc.get_dictionary_mut(page_id) {
        page_dict.set("Resources", Object::Dictionary(res_dict));
    }
    Ok(name)
}

fn clone_object_into(
    src: &Document,
    dst: &mut Document,
    obj: &Object,
    id_map: &mut HashMap<ObjectId, ObjectId>,
) -> Result<Object> {
    match obj {
        Object::Reference(old_id) => {
            if let Some(&new_id) = id_map.get(old_id) {
                return Ok(Object::Reference(new_id));
            }
            // Reserve new ObjectId first to safely handle any cyclic references.
            let new_id = dst.new_object_id();
            id_map.insert(*old_id, new_id);
            let target = src
                .get_object(*old_id)
                .with_context(|| format!("Missing referenced object {:?}", old_id))?;
            let cloned = clone_object_into(src, dst, target, id_map)?;
            dst.objects.insert(new_id, cloned);
            Ok(Object::Reference(new_id))
        }
        Object::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(clone_object_into(src, dst, item, id_map)?);
            }
            Ok(Object::Array(out))
        }
        Object::Dictionary(dict) => {
            let mut out = Dictionary::new();
            for (k, v) in dict.iter() {
                out.set(k.clone(), clone_object_into(src, dst, v, id_map)?);
            }
            Ok(Object::Dictionary(out))
        }
        Object::Stream(stream) => {
            let mut new_dict = Dictionary::new();
            for (k, v) in stream.dict.iter() {
                new_dict.set(k.clone(), clone_object_into(src, dst, v, id_map)?);
            }
            Ok(Object::Stream(Stream::new(new_dict, stream.content.clone())))
        }
        other => Ok(other.clone()),
    }
}
