use std::path::Path;

use pajvo::analyzer::{analyze_pdf, detect_fields_from_primitives, Dot, HSeg, PagePrimitives, VSeg};
use pajvo::exporter::export_filled_pdf;
use pajvo::fonts::AVAILABLE_FONTS;
use pajvo::model::{sort_fields_reading_order, DocumentModel, FieldKind, FormField, Rect};
use pajvo::poppler_ffi::PopplerDocument;
use pajvo::text_fit::render_field_text;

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
