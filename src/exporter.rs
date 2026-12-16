use std::collections::HashMap;
use std::path::Path;

use anyhow::{anyhow, Context, Result};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

use crate::analyzer::resolve_page_box;
use crate::model::{DocumentModel, PageData};
use crate::text_fit::render_field_text;

/// Non-destructively export the filled PDF by rendering only the user's text layer with PangoCairo
/// (embedding exact font subsets) and stamping each overlay page onto the original PDF as a Form XObject.
pub fn export_filled_pdf(model: &DocumentModel, output_path: &Path) -> Result<()> {
    let mut orig_doc = Document::load(&model.pdf_path).with_context(|| {
        format!(
            "Failed to load original PDF {}",
            model.pdf_path.display()
        )
    })?;

    let page_ids: Vec<ObjectId> = orig_doc.get_pages().into_values().collect();

    for (page_idx, page_data) in model.pages.iter().enumerate() {
        let has_text = page_data.fields.iter().any(|f| !f.text.is_empty());
        if !has_text {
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

    orig_doc
        .save(output_path)
        .with_context(|| format!("Failed to save filled PDF to {}", output_path.display()))?;
    Ok(())
}

fn render_overlay_pdf_page(page: &PageData) -> Result<Vec<u8>> {
    let surface = cairo::PdfSurface::for_stream(page.width, page.height, Vec::<u8>::new())
        .map_err(|e| anyhow!("Failed to create Cairo PdfSurface: {}", e))?;
    {
        let cr = cairo::Context::new(&surface)
            .map_err(|e| anyhow!("Failed to create Cairo Context for PDF overlay: {}", e))?;
        for field in &page.fields {
            if !field.text.is_empty() {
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

    // Attach Form XObject under a unique name in the original page's /Resources /XObject dict.
    let xobj_name = b"PajvoOverlay".to_vec();
    attach_xobject_to_page(orig_doc, orig_page_id, &xobj_name, form_id)?;

    // Wrap original page content in `q ... Q` and draw our Form XObject on top.
    let (box_x0, box_y0, _, _) = resolve_page_box(orig_doc, orig_page_id, page_data.height);
    let prefix_id = orig_doc.add_object(Object::Stream(Stream::new(
        Dictionary::new(),
        b"q\n".to_vec(),
    )));
    let suffix_cmd = format!(
        "\nQ\nq 1 0 0 1 {:.4} {:.4} cm /PajvoOverlay Do Q\n",
        box_x0, box_y0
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
    name: &[u8],
    xobj_id: ObjectId,
) -> Result<()> {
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

    xobj_dict.set(name.to_vec(), Object::Reference(xobj_id));
    res_dict.set("XObject", Object::Dictionary(xobj_dict));

    if let Ok(page_dict) = doc.get_dictionary_mut(page_id) {
        page_dict.set("Resources", Object::Dictionary(res_dict));
    }
    Ok(())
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
