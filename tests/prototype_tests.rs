use std::path::Path;

use pajvo::analyzer::{analyze_pdf, detect_fields_from_primitives, Dot, HSeg, PagePrimitives, VSeg};
use pajvo::exporter::{export_filled_pdf, load_lopdf_document_from_bytes};
use pajvo::fonts::AVAILABLE_FONTS;
use pajvo::model::{
    sort_fields_reading_order, DocumentModel, FieldKind, FormField, PageData, Rect, ResizeHandle,
};
use pajvo::poppler_ffi::PopplerDocument;
use pajvo::text_fit::{field_base_font_size, line_cursor_x, render_field_text};

fn create_visual_test_pdf(path: &Path) {
    let surface = cairo::PdfSurface::new(595.0, 842.0, path).expect("create PdfSurface");
    let cr = cairo::Context::new(&surface).expect("create Context");

    // Draw a 6-cell closed comb field
    cr.set_source_rgb(0.0, 0.0, 0.0);
    cr.set_line_width(0.8);
    for i in 0..6 {
        cr.rectangle(60.0 + i as f64 * 20.0, 100.0, 20.0, 24.0);
    }
    cr.stroke().unwrap();

    // Draw a 5-cell open-top comb field
    cr.move_to(60.0, 180.0);
    cr.line_to(160.0, 180.0);
    for i in 0..=5 {
        let x = 60.0 + i as f64 * 20.0;
        cr.move_to(x, 170.0);
        cr.line_to(x, 180.0);
    }
    cr.stroke().unwrap();

    // Draw a vector dotted line
    cr.set_dash(&[1.5, 3.0], 0.0);
    cr.move_to(60.0, 240.0);
    cr.line_to(340.0, 240.0);
    cr.stroke().unwrap();
    cr.set_dash(&[], 0.0);

    // Draw a text-period dotted line
    let layout = pangocairo::functions::create_layout(&cr);
    let mut desc = pango::FontDescription::new();
    desc.set_family("Liberation Sans");
    desc.set_absolute_size(11.0 * pango::SCALE as f64);
    layout.set_font_description(Some(&desc));
    layout.set_text("..................................................");
    cr.move_to(60.0, 290.0);
    pangocairo::functions::show_layout(&cr, &layout);

    cr.show_page().unwrap();
    surface.finish();
}

#[test]
fn curated_fonts_satisfy_readme_requirements() {
    assert!(!AVAILABLE_FONTS.is_empty());
    assert!(
        AVAILABLE_FONTS.len() <= 5,
        "README specifies up to 5 fonts, got {}",
        AVAILABLE_FONTS.len()
    );
    assert!(
        AVAILABLE_FONTS.iter().any(|f| f.is_monospace),
        "README requires at least one monospaced font"
    );
}

#[test]
fn every_character_fits_strictly_inside_its_comb_rectangle_for_all_fonts() {
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 400, 100).unwrap();
    let cr = cairo::Context::new(&surface).unwrap();

    let boxes: Vec<Rect> = (0..8)
        .map(|i| Rect::new(20.0 + i as f64 * 16.0, 20.0, 16.0, 20.0))
        .collect();

    // Stress-test wide, narrow, descender, and diacritic glyphs across every bundled font!
    let tricky_text = "WMgIÁČğ9";

    for font_idx in 0..AVAILABLE_FONTS.len() {
        let field = FormField {
            id: 1,
            page_index: 0,
            kind: FieldKind::Comb {
                boxes: boxes.clone(),
            },
            text: tricky_text.to_string(),
            font_index: font_idx,
            font_size: None,
            auto_detected: true,
        };

        let placements = render_field_text(&cr, &field, (0.0, 0.0, 0.0));
        assert_eq!(placements.len(), 8);

        for (i, p) in placements.iter().enumerate() {
            let cell = boxes[i];
            let eps = 0.25;
            assert!(
                p.ink_rect.x >= cell.x + 0.5 - eps
                    && p.ink_rect.right() <= cell.right() - 0.5 + eps
                    && p.ink_rect.y >= cell.y + 0.5 - eps
                    && p.ink_rect.bottom() <= cell.bottom() - 0.5 + eps,
                "Font {} cell {} glyph overflowed box {:?}: ink {:?}",
                AVAILABLE_FONTS[font_idx].display_name,
                i,
                cell,
                p.ink_rect
            );
        }
    }
}

#[test]
fn detect_visual_fields_and_export_non_destructive_pdf() {
    let tmp_dir = std::env::temp_dir().join("pajvo_test_run");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let input_pdf = tmp_dir.join("visual_input.pdf");
    let output_pdf = tmp_dir.join("visual_filled.pdf");

    create_visual_test_pdf(&input_pdf);

    let poppler = PopplerDocument::open(&input_pdf).expect("open generated PDF with Poppler");
    assert_eq!(poppler.n_pages(), 1);

    let pages = analyze_pdf(&input_pdf, &poppler).expect("analyze visual PDF");
    assert_eq!(pages.len(), 1);

    let fields = &pages[0].fields;
    let comb_counts: Vec<usize> = fields
        .iter()
        .filter_map(|f| match &f.kind {
            FieldKind::Comb { boxes } => Some(boxes.len()),
            _ => None,
        })
        .collect();
    let line_count = fields
        .iter()
        .filter(|f| matches!(f.kind, FieldKind::Line { .. }))
        .count();

    assert!(
        comb_counts.contains(&6),
        "Expected 6-cell closed comb to be detected; found combs: {:?}",
        comb_counts
    );
    assert!(
        comb_counts.contains(&5),
        "Expected 5-cell open-top comb to be detected; found combs: {:?}",
        comb_counts
    );
    assert!(
        line_count >= 2,
        "Expected >=2 dotted lines (vector + text-period) to be detected; found {}",
        line_count
    );

    // Fill the detected fields and export non-destructively
    let mut model = DocumentModel::new(input_pdf.clone(), pages);
    for f in &mut model.pages[0].fields {
        match &f.kind {
            FieldKind::Comb { boxes } if boxes.len() == 6 => {
                f.font_index = 0; // Liberation Mono
                f.insert_text(0, "PAJVO!");
            }
            FieldKind::Comb { boxes } if boxes.len() == 5 => {
                f.font_index = 1; // Liberation Sans
                f.insert_text(0, "12345");
            }
            FieldKind::Line { .. } => {
                f.font_index = 2; // Liberation Serif
                f.insert_text(0, "Hello Visual Form");
            }
            _ => {}
        }
    }

    export_filled_pdf(&model, &output_pdf).expect("export filled PDF");
    assert!(output_pdf.exists());

    // Verify exported PDF opens cleanly in Poppler and contains the newly stamped text!
    let exported = PopplerDocument::open(&output_pdf).expect("open exported PDF with Poppler");
    assert_eq!(exported.n_pages(), 1);
    let page = exported.page(0).unwrap();
    let extracted_text: String = page.text_layout().into_iter().map(|(c, _)| c).collect();
    assert!(
        extracted_text.contains("Hello Visual Form"),
        "Exported PDF should contain stamped line text, got: {:?}",
        extracted_text
    );
    assert!(
        extracted_text.contains('P') && extracted_text.contains('J') && extracted_text.contains('5'),
        "Exported PDF should contain stamped comb characters, got: {:?}",
        extracted_text
    );

    let _ = std::fs::remove_file(&input_pdf);
    let _ = std::fs::remove_file(&output_pdf);
}

#[test]
fn detect_scanned_raster_pdf_via_fallback() {
    let tmp_dir = std::env::temp_dir().join("pajvo_test_run");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let scanned_pdf = tmp_dir.join("scanned_only.pdf");

    // Render a visual form onto a raster ImageSurface first, then embed ONLY that bitmap into a PDF
    // so there are zero vector paths and zero text objects in the PDF content stream.
    let img_surf = cairo::ImageSurface::create(cairo::Format::ARgb32, 595 * 2, 842 * 2).unwrap();
    {
        let icr = cairo::Context::new(&img_surf).unwrap();
        icr.set_source_rgb(1.0, 1.0, 1.0);
        icr.paint().unwrap();
        icr.scale(2.0, 2.0);
        icr.set_source_rgb(0.0, 0.0, 0.0);
        icr.set_line_width(1.2);
        // 5-cell comb
        for i in 0..5 {
            icr.rectangle(80.0 + i as f64 * 22.0, 120.0, 22.0, 26.0);
        }
        icr.stroke().unwrap();
        // Dotted line made of individual dots
        for i in 0..35 {
            icr.rectangle(80.0 + i as f64 * 6.0, 220.0, 2.0, 2.0);
        }
        icr.fill().unwrap();
    }

    {
        let pdf_surf = cairo::PdfSurface::new(595.0, 842.0, &scanned_pdf).unwrap();
        let pcr = cairo::Context::new(&pdf_surf).unwrap();
        pcr.scale(0.5, 0.5);
        pcr.set_source_surface(&img_surf, 0.0, 0.0).unwrap();
        pcr.paint().unwrap();
        pcr.show_page().unwrap();
        pdf_surf.finish();
    }

    let poppler = PopplerDocument::open(&scanned_pdf).expect("open scanned PDF");
    let pages = analyze_pdf(&scanned_pdf, &poppler).expect("analyze scanned PDF");
    let fields = &pages[0].fields;

    let has_5_comb = fields
        .iter()
        .any(|f| matches!(&f.kind, FieldKind::Comb { boxes } if boxes.len() == 5));
    let has_dotted_line = fields
        .iter()
        .any(|f| matches!(f.kind, FieldKind::Line { .. }));

    assert!(
        has_5_comb,
        "Expected raster fallback to detect 5-cell comb; got {:?}",
        fields
    );
    assert!(
        has_dotted_line,
        "Expected raster fallback to detect dotted line; got {:?}",
        fields
    );

    let _ = std::fs::remove_file(&scanned_pdf);
}

#[test]
fn staircase_primitives_never_violate_total_order_in_sort() {
    // Adversarial staircase coordinates where consecutive items are within each
    // tolerance threshold while endpoints exceed it and x decreases — a classic
    // non-transitive cycle under tolerance-based `sort_by` comparators.
    let mut prims = PagePrimitives::default();

    for i in 0..40 {
        let f = i as f64;
        prims.dots.push(Dot {
            x: 500.0 - f * 5.0,
            y: 100.0 + f * 1.0,
        });
        prims.h_segs.push(HSeg {
            y: 200.0 + f * 0.8,
            x0: 400.0 - f * 6.0,
            x1: 420.0 - f * 6.0,
            dashed: i % 2 == 0,
        });
        prims.v_segs.push(VSeg {
            x: 100.0 + f * 0.8,
            y0: 400.0 - f * 6.0,
            y1: 420.0 - f * 6.0,
        });
        prims.rects.push(Rect::new(450.0 - f * 8.0, 300.0 + f * 2.0, 14.0, 18.0));
    }

    // Also include a genuine horizontal dotted line and a 4-cell comb to ensure detection still works.
    for i in 0..12 {
        prims.dots.push(Dot {
            x: 60.0 + i as f64 * 5.0,
            y: 520.0 + if i % 2 == 0 { 0.0 } else { 0.4 },
        });
    }
    for i in 0..4 {
        prims.rects.push(Rect::new(60.0 + i as f64 * 16.0, 600.0, 16.0, 20.0));
    }

    let fields = detect_fields_from_primitives(0, &prims);
    assert!(
        fields
            .iter()
            .any(|f| matches!(&f.kind, FieldKind::Comb { boxes } if boxes.len() == 4)),
        "Expected 4-cell comb to be detected alongside staircase primitives"
    );
    assert!(
        fields
            .iter()
            .any(|f| matches!(f.kind, FieldKind::Line { baseline_y, .. } if (baseline_y - 520.2).abs() < 2.0)),
        "Expected horizontal dotted line to be detected alongside staircase dots"
    );
}

#[test]
fn sort_fields_reading_order_handles_staircase_without_panic() {
    let mut fields: Vec<FormField> = (0..30)
        .map(|i| FormField {
            id: i as u64 + 1,
            page_index: 0,
            kind: FieldKind::Line {
                x_start: 500.0 - i as f64 * 10.0,
                x_end: 540.0 - i as f64 * 10.0,
                baseline_y: 100.0 + i as f64 * 5.0,
                max_height: 14.0,
            },
            text: String::new(),
            font_index: 0,
            font_size: None,
            auto_detected: true,
        })
        .collect();

    sort_fields_reading_order(&mut fields);
    assert_eq!(fields.len(), 30);

    // Verify a clear two-row layout sorts top row left-to-right, then bottom row left-to-right.
    let mut layout = vec![
        FormField {
            id: 1,
            page_index: 0,
            kind: FieldKind::FreeText {
                x: 200.0,
                baseline_y: 200.0,
                max_width: 80.0,
                font_size: 12.0,
            },
            text: String::new(),
            font_index: 0,
            font_size: None,
            auto_detected: false,
        },
        FormField {
            id: 2,
            page_index: 0,
            kind: FieldKind::FreeText {
                x: 220.0,
                baseline_y: 100.0,
                max_width: 80.0,
                font_size: 12.0,
            },
            text: String::new(),
            font_index: 0,
            font_size: None,
            auto_detected: false,
        },
        FormField {
            id: 3,
            page_index: 0,
            kind: FieldKind::FreeText {
                x: 80.0,
                baseline_y: 104.0,
                max_width: 80.0,
                font_size: 12.0,
            },
            text: String::new(),
            font_index: 0,
            font_size: None,
            auto_detected: false,
        },
        FormField {
            id: 4,
            page_index: 0,
            kind: FieldKind::FreeText {
                x: 80.0,
                baseline_y: 202.0,
                max_width: 80.0,
                font_size: 12.0,
            },
            text: String::new(),
            font_index: 0,
            font_size: None,
            auto_detected: false,
        },
    ];
    sort_fields_reading_order(&mut layout);
    let ids: Vec<u64> = layout.iter().map(|f| f.id).collect();
    assert_eq!(ids, vec![3, 2, 4, 1]);
}

#[test]
fn staircase_text_dots_pdf_analyzes_without_panic() {
    let tmp_dir = std::env::temp_dir().join("pajvo_test_run");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let pdf_path = tmp_dir.join("staircase_text_dots.pdf");

    {
        let surface = cairo::PdfSurface::new(595.0, 842.0, &pdf_path).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let layout = pangocairo::functions::create_layout(&cr);
        let mut desc = pango::FontDescription::new();
        desc.set_family("Liberation Sans");
        desc.set_absolute_size(11.0 * pango::SCALE as f64);
        layout.set_font_description(Some(&desc));

        // 30 dots in a staircase separated by 1.5 pt vertically with decreasing x.
        layout.set_text(".");
        for i in 0..30 {
            cr.move_to(500.0 - i as f64 * 10.0, 100.0 + i as f64 * 1.5);
            pangocairo::functions::show_layout(&cr, &layout);
        }

        // Plus a real dotted line below.
        layout.set_text("........................................");
        cr.move_to(60.0, 300.0);
        pangocairo::functions::show_layout(&cr, &layout);

        cr.show_page().unwrap();
        surface.finish();
    }

    let poppler = PopplerDocument::open(&pdf_path).expect("open staircase PDF");
    let pages = analyze_pdf(&pdf_path, &poppler).expect("analyze staircase PDF");
    assert_eq!(pages.len(), 1);
    assert!(
        pages[0]
            .fields
            .iter()
            .any(|f| matches!(f.kind, FieldKind::Line { .. })),
        "Expected real dotted text line to be detected"
    );

    let _ = std::fs::remove_file(&pdf_path);
}

#[test]
fn detect_toggle_and_export_checkbox_crossmark() {
    let tmp_dir = std::env::temp_dir().join("pajvo_test_run");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let input_pdf = tmp_dir.join("checkbox_input.pdf");
    let output_pdf = tmp_dir.join("checkbox_filled.pdf");

    {
        let surface = cairo::PdfSurface::new(595.0, 842.0, &input_pdf).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_rgb(0.0, 0.0, 0.0);
        cr.set_line_width(0.8);
        // Standalone checkbox 1 (stroked)
        cr.rectangle(70.0, 120.0, 16.0, 16.0);
        cr.stroke().unwrap();
        // Standalone checkbox 2 (drawn via thin filled bars after a dashed stroke)
        cr.set_dash(&[2.0, 2.0], 0.0);
        cr.move_to(70.0, 80.0);
        cr.line_to(200.0, 80.0);
        cr.stroke().unwrap();
        // Keep dash active when filling thin border rectangles (fills must ignore PDF dash state)
        cr.rectangle(70.0, 180.0, 14.0, 0.6);
        cr.rectangle(70.0, 193.4, 14.0, 0.6);
        cr.rectangle(70.0, 180.0, 0.6, 14.0);
        cr.rectangle(83.4, 180.0, 0.6, 14.0);
        cr.fill().unwrap();

        cr.show_page().unwrap();
        surface.finish();
    }

    let poppler = PopplerDocument::open(&input_pdf).expect("open checkbox PDF");
    let pages = analyze_pdf(&input_pdf, &poppler).expect("analyze checkbox PDF");
    let checkboxes: Vec<_> = pages[0]
        .fields
        .iter()
        .filter(|f| matches!(f.kind, FieldKind::Checkbox { .. }))
        .collect();
    assert_eq!(
        checkboxes.len(),
        2,
        "Expected both standalone checkboxes to be detected, got {:?}",
        pages[0].fields
    );

    // Check only the first checkbox and export; verify dark crossmark pixels appear inside box 1
    // while box 2 remains blank inside.
    let mut model = DocumentModel::new(input_pdf.clone(), pages);
    let mut toggled = 0;
    for f in &mut model.pages[0].fields {
        if matches!(f.kind, FieldKind::Checkbox { .. }) {
            if toggled == 0 {
                assert!(f.toggle_checkbox());
                assert!(f.has_content());
            } else {
                assert!(!f.has_content());
            }
            toggled += 1;
        }
    }

    export_filled_pdf(&model, &output_pdf).expect("export checkbox PDF");
    let exported = PopplerDocument::open(&output_pdf).expect("open exported checkbox PDF");
    let page = exported.page(0).unwrap();
    let dpi = 144.0;
    let scale = dpi / 72.0;
    let (w, h, gray) = page.render_grayscale(dpi).unwrap();

    let count_dark_inside = |rect: Rect| -> usize {
        let x0 = ((rect.x + 3.0) * scale).round() as usize;
        let x1 = ((rect.right() - 3.0) * scale).round() as usize;
        let y0 = ((rect.y + 3.0) * scale).round() as usize;
        let y1 = ((rect.bottom() - 3.0) * scale).round() as usize;
        let mut dark = 0;
        for py in y0..y1.min(h) {
            for px in x0..x1.min(w) {
                if gray[py * w + px] < 180 {
                    dark += 1;
                }
            }
        }
        dark
    };

    let dark_checked = count_dark_inside(Rect::new(70.0, 120.0, 16.0, 16.0));
    let dark_unchecked = count_dark_inside(Rect::new(70.0, 180.0, 14.0, 14.0));
    assert!(
        dark_checked > 20,
        "Expected crossmark ink inside checked box, found {} dark px",
        dark_checked
    );
    assert_eq!(
        dark_unchecked, 0,
        "Expected unchecked box interior to stay empty, found {} dark px",
        dark_unchecked
    );

    let _ = std::fs::remove_file(&input_pdf);
    let _ = std::fs::remove_file(&output_pdf);
}

#[test]
fn custom_font_size_and_field_translation_work_for_all_kinds() {
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 400, 120).unwrap();
    let cr = cairo::Context::new(&surface).unwrap();

    let mut line = FormField {
        id: 1,
        page_index: 0,
        kind: FieldKind::Line {
            x_start: 40.0,
            x_end: 200.0,
            baseline_y: 80.0,
            max_height: 16.0,
        },
        text: "Longer sample text".to_string(),
        font_index: 0,
        font_size: Some(6.0),
        auto_detected: true,
    };
    let cursor_small = line_cursor_x(&cr, &line, line.grapheme_len());
    assert!((field_base_font_size(&line) - 6.0).abs() < 1e-6);

    line.font_size = Some(14.0);
    let cursor_large = line_cursor_x(&cr, &line, line.grapheme_len());
    assert!(
        cursor_large > cursor_small + 20.0,
        "Expected larger custom font size to advance caret further: small={}, large={}",
        cursor_small,
        cursor_large
    );

    // Moving the field shifts its geometry cleanly.
    line.translate(15.0, -7.5);
    match line.kind {
        FieldKind::Line {
            x_start,
            x_end,
            baseline_y,
            ..
        } => {
            assert!((x_start - 55.0).abs() < 1e-6);
            assert!((x_end - 215.0).abs() < 1e-6);
            assert!((baseline_y - 72.5).abs() < 1e-6);
        }
        _ => panic!("expected Line"),
    }
}

#[test]
fn text_dotted_line_baseline_sits_at_dots_not_below_descender() {
    let tmp_dir = std::env::temp_dir().join("pajvo_test_run");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let pdf_path = tmp_dir.join("dotted_baseline_test.pdf");

    {
        let surface = cairo::PdfSurface::new(595.0, 842.0, &pdf_path).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let layout = pangocairo::functions::create_layout(&cr);
        let mut desc = pango::FontDescription::new();
        desc.set_family("Liberation Serif");
        desc.set_absolute_size(12.0 * pango::SCALE as f64);
        layout.set_font_description(Some(&desc));
        layout.set_text("..................................................");
        cr.move_to(60.0, 200.0);
        pangocairo::functions::show_layout(&cr, &layout);
        cr.show_page().unwrap();
        surface.finish();
    }

    let poppler = PopplerDocument::open(&pdf_path).unwrap();
    let pages = analyze_pdf(&pdf_path, &poppler).unwrap();
    let pp = poppler.page(0).unwrap();
    let dot_bottom = pp
        .text_layout()
        .into_iter()
        .find(|(ch, _)| *ch == '.')
        .map(|(_, r)| r.bottom())
        .expect("dot layout rect");

    let line_y = pages[0]
        .fields
        .iter()
        .find_map(|f| match f.kind {
            FieldKind::Line { baseline_y, .. } => Some(baseline_y),
            _ => None,
        })
        .expect("detected dotted line");

    // Baseline must sit clearly above the font descender bottom so entered text does not collide with dots.
    assert!(
        line_y < dot_bottom - 1.5,
        "Expected line baseline ({:.2}) above dot descender bottom ({:.2})",
        line_y,
        dot_bottom
    );

    let _ = std::fs::remove_file(&pdf_path);
}

#[test]
fn detect_single_cell_open_top_box_without_stealing_closed_checkbox() {
    let tmp_dir = std::env::temp_dir().join("pajvo_test_run");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let pdf_path = tmp_dir.join("single_open_box.pdf");

    {
        let surface = cairo::PdfSurface::new(595.0, 842.0, &pdf_path).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_rgb(0.0, 0.0, 0.0);

        // Single-cell open-top character box (`|_|`) drawn with thin filled bars like government forms
        // (left wall, right wall, bottom bar; open on top).
        cr.rectangle(206.0, 200.0, 0.5, 11.0);
        cr.rectangle(222.5, 200.0, 0.5, 11.0);
        cr.rectangle(206.0, 211.0, 17.0, 0.5);
        cr.fill().unwrap();

        // A closed standalone checkbox nearby (4 sides) must stay a Checkbox, not a 1-cell comb.
        cr.set_line_width(0.8);
        cr.rectangle(206.0, 260.0, 14.0, 14.0);
        cr.stroke().unwrap();

        cr.show_page().unwrap();
        surface.finish();
    }

    let poppler = PopplerDocument::open(&pdf_path).expect("open single-open-box PDF");
    let pages = analyze_pdf(&pdf_path, &poppler).expect("analyze single-open-box PDF");
    let fields = &pages[0].fields;

    let single_combs: Vec<_> = fields
        .iter()
        .filter(|f| matches!(&f.kind, FieldKind::Comb { boxes } if boxes.len() == 1))
        .collect();
    let checkboxes: Vec<_> = fields
        .iter()
        .filter(|f| matches!(f.kind, FieldKind::Checkbox { .. }))
        .collect();

    assert_eq!(
        single_combs.len(),
        1,
        "Expected 1 single-cell open-top character box, got fields: {:?}",
        fields
    );
    assert_eq!(
        checkboxes.len(),
        1,
        "Expected closed square box to remain a Checkbox, got fields: {:?}",
        fields
    );

    let _ = std::fs::remove_file(&pdf_path);
}

#[test]
fn export_reopen_overwrite_and_recover_from_stale_prev_pointer() {
    let tmp_dir = std::env::temp_dir().join("pajvo_test_run");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let pdf_path = tmp_dir.join("reexport_cycle.pdf");

    create_visual_test_pdf(&pdf_path);

    // Inject a stale `/Prev` into the trailer to simulate a linearized source PDF.
    {
        let mut doc = lopdf::Document::load(&pdf_path).unwrap();
        doc.trailer.set("Prev", lopdf::Object::Integer(999999));
        doc.save(&pdf_path).unwrap();
    }

    // Raw lopdf fails on the broken `/Prev`, while our resilient loader recovers cleanly.
    let broken_bytes = std::fs::read(&pdf_path).unwrap();
    assert!(
        lopdf::Document::load_mem(&broken_bytes).is_err(),
        "Expected raw lopdf to fail on bogus /Prev"
    );
    assert!(
        load_lopdf_document_from_bytes(&broken_bytes).is_ok(),
        "Expected resilient loader to recover from bogus /Prev"
    );

    // First session: fill text and overwrite `pdf_path` in place.
    let pop1 = PopplerDocument::open(&pdf_path).unwrap();
    let pages1 = analyze_pdf(&pdf_path, &pop1).unwrap();
    let mut model1 = DocumentModel::new(pdf_path.clone(), pages1).with_source_bytes(broken_bytes);
    let id1 = model1.add_field(
        0,
        FieldKind::FreeText {
            x: 80.0,
            baseline_y: 400.0,
            max_width: 180.0,
            font_size: 12.0,
        },
        false,
    );
    model1.field_mut(id1).unwrap().insert_text(0, "PASS_ONE");
    export_filled_pdf(&model1, &pdf_path).expect("first overwrite export");

    // Exported PDF must now have NO `/Prev` and load cleanly with raw lopdf.
    let raw_after_1 = lopdf::Document::load(&pdf_path).expect("raw lopdf load after first export");
    assert!(
        !raw_after_1.trailer.has(b"Prev"),
        "Exported PDF trailer must not retain stale /Prev"
    );

    // Second session: reopen the already-filled PDF, add more text on the same page,
    // and overwrite the same file again — both PASS_ONE and PASS_TWO must survive!
    let bytes2 = std::fs::read(&pdf_path).unwrap();
    let pop2 = PopplerDocument::open(&pdf_path).unwrap();
    let pages2 = analyze_pdf(&pdf_path, &pop2).unwrap();
    let mut model2 = DocumentModel::new(pdf_path.clone(), pages2).with_source_bytes(bytes2);
    let id2 = model2.add_field(
        0,
        FieldKind::FreeText {
            x: 80.0,
            baseline_y: 440.0,
            max_width: 180.0,
            font_size: 12.0,
        },
        false,
    );
    model2.field_mut(id2).unwrap().insert_text(0, "PASS_TWO");
    export_filled_pdf(&model2, &pdf_path).expect("second overwrite export");

    let pop3 = PopplerDocument::open(&pdf_path).unwrap();
    let text: String = pop3
        .page(0)
        .unwrap()
        .text_layout()
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    assert!(
        text.contains("PASS_ONE"),
        "Expected first-pass overlay text to survive re-export, got: {:?}",
        text
    );
    assert!(
        text.contains("PASS_TWO"),
        "Expected second-pass overlay text to appear after re-export, got: {:?}",
        text
    );

    let _ = std::fs::remove_file(&pdf_path);
}

#[test]
fn undo_redo_and_field_resizing_work_across_field_kinds() {
    let mut model = DocumentModel::new(
        std::path::PathBuf::from("dummy.pdf"),
        vec![PageData {
            width: 595.0,
            height: 842.0,
            fields: Vec::new(),
        }],
    );

    assert!(!model.can_undo());
    assert!(!model.can_redo());

    // 1. Add FreeText field
    model.record_undo();
    let ft_id = model.add_field(
        0,
        FieldKind::FreeText {
            x: 100.0,
            baseline_y: 200.0,
            max_width: 120.0,
            font_size: 12.0,
        },
        false,
    );
    model.active_field_id = Some(ft_id);
    assert!(model.can_undo());

    // 2. Type text
    model.record_undo();
    model.active_field_mut().unwrap().insert_text(0, "Hello");

    // 3. Resize horizontally (East) and then corner (SouthEast)
    let orig = model.active_field().unwrap().clone();
    let orig_bb = orig.bounding_rect();
    model.record_undo();
    model
        .active_field_mut()
        .unwrap()
        .resize_from(&orig, ResizeHandle::East, 60.0, 0.0);
    let after_east = model.active_field().unwrap().bounding_rect();
    assert!((after_east.width - (orig_bb.width + 60.0)).abs() < 1e-6);
    assert!((after_east.height - orig_bb.height).abs() < 1e-6);

    let orig2 = model.active_field().unwrap().clone();
    model.record_undo();
    model
        .active_field_mut()
        .unwrap()
        .resize_from(&orig2, ResizeHandle::SouthEast, 20.0, 14.5);
    let after_se = model.active_field().unwrap().clone();
    assert!(after_se.bounding_rect().width > after_east.width + 15.0);
    assert!(after_se.font_size.unwrap() > 18.0);

    // 4. Delete field, then Undo restores it!
    model.record_undo();
    assert!(model.remove_active_field());
    assert!(model.pages[0].fields.is_empty());

    assert!(model.undo());
    assert_eq!(model.pages[0].fields.len(), 1);
    assert_eq!(model.active_field().unwrap().text, "Hello");
    assert!(model.active_field().unwrap().font_size.unwrap() > 18.0);

    // Undo corner resize -> back to East-resized width
    assert!(model.undo());
    assert!((model.active_field().unwrap().bounding_rect().width - 180.0).abs() < 1e-6);

    // Undo East resize -> back to 120 width
    assert!(model.undo());
    assert!((model.active_field().unwrap().bounding_rect().width - 120.0).abs() < 1e-6);

    // Undo typing -> empty text
    assert!(model.undo());
    assert_eq!(model.active_field().unwrap().text, "");

    // Undo creation -> 0 fields
    assert!(model.undo());
    assert!(model.pages[0].fields.is_empty());
    assert!(!model.can_undo());
    assert!(model.can_redo());

    // Redo restores creation and typing
    assert!(model.redo());
    assert_eq!(model.pages[0].fields.len(), 1);
    assert!(model.redo());
    assert_eq!(model.active_field().unwrap().text, "Hello");

    // Verify Comb and Line resizing preserve invariants
    let mut comb = FormField {
        id: 10,
        page_index: 0,
        kind: FieldKind::Comb {
            boxes: vec![
                Rect::new(50.0, 100.0, 20.0, 20.0),
                Rect::new(70.0, 100.0, 20.0, 20.0),
            ],
        },
        text: "AB".to_string(),
        font_index: 0,
        font_size: None,
        auto_detected: false,
    };
    let comb_orig = comb.clone();
    comb.resize_from(&comb_orig, ResizeHandle::SouthEast, 40.0, 10.0);
    assert!((comb.bounding_rect().width - 80.0).abs() < 1e-6);
    assert!((comb.bounding_rect().height - 30.0).abs() < 1e-6);
    if let FieldKind::Comb { boxes } = &comb.kind {
        assert!((boxes[0].width - 40.0).abs() < 1e-6);
        assert!((boxes[1].x - 90.0).abs() < 1e-6);
    } else {
        panic!("expected Comb");
    }

    let mut line = FormField {
        id: 11,
        page_index: 0,
        kind: FieldKind::Line {
            x_start: 60.0,
            x_end: 160.0,
            baseline_y: 300.0,
            max_height: 16.0,
        },
        text: "Line".to_string(),
        font_index: 0,
        font_size: None,
        auto_detected: true,
    };
    let line_orig = line.clone();
    line.resize_from(&line_orig, ResizeHandle::West, -20.0, 0.0);
    if let FieldKind::Line { x_start, x_end, .. } = line.kind {
        assert!((x_start - 40.0).abs() < 1e-6);
        assert!((x_end - 160.0).abs() < 1e-6);
    } else {
        panic!("expected Line");
    }
}
