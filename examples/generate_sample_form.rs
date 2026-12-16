use std::path::Path;

/// Generates a visual-only PDF form (no AcroForm metadata!) with:
/// - Closed character-box combs (e.g. First Name, Date of Birth, Postal Code)
/// - Open-top comb ticks (e.g. Account ID)
/// - Dotted lines drawn with PDF dash patterns
/// - Dotted lines drawn with text period characters (`........`)
fn main() {
    let out_path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "sample_form.pdf".to_string());
    generate_sample_form(Path::new(&out_path)).expect("Failed to generate sample form PDF");
    println!("Generated visual sample form at {}", out_path);
}

fn draw_label(cr: &cairo::Context, x: f64, y: f64, text: &str, size: f64, bold: bool) {
    let layout = pangocairo::functions::create_layout(cr);
    let mut desc = pango::FontDescription::new();
    desc.set_family("Liberation Sans");
    if bold {
        desc.set_weight(pango::Weight::Bold);
    }
    desc.set_absolute_size(size * pango::SCALE as f64);
    layout.set_font_description(Some(&desc));
    layout.set_text(text);
    cr.set_source_rgb(0.1, 0.1, 0.1);
    cr.move_to(x, y);
    pangocairo::functions::show_layout(cr, &layout);
}

fn draw_comb(cr: &cairo::Context, x: f64, y: f64, count: usize, cell_w: f64, cell_h: f64) {
    cr.set_source_rgb(0.15, 0.15, 0.15);
    cr.set_line_width(0.9);
    cr.set_dash(&[], 0.0);
    for i in 0..count {
        cr.rectangle(x + i as f64 * cell_w, y, cell_w, cell_h);
    }
    let _ = cr.stroke();
}

fn draw_open_comb(cr: &cairo::Context, x: f64, baseline_y: f64, count: usize, cell_w: f64, tick_h: f64) {
    cr.set_source_rgb(0.15, 0.15, 0.15);
    cr.set_line_width(0.9);
    cr.set_dash(&[], 0.0);
    cr.move_to(x, baseline_y);
    cr.line_to(x + count as f64 * cell_w, baseline_y);
    for i in 0..=count {
        let tx = x + i as f64 * cell_w;
        cr.move_to(tx, baseline_y - tick_h);
        cr.line_to(tx, baseline_y);
    }
    let _ = cr.stroke();
}

fn draw_dotted_line(cr: &cairo::Context, x0: f64, x1: f64, y: f64) {
    cr.set_source_rgb(0.2, 0.2, 0.2);
    cr.set_line_width(0.9);
    cr.set_dash(&[1.5, 3.0], 0.0);
    cr.move_to(x0, y);
    cr.line_to(x1, y);
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
}

fn generate_sample_form(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let surface = cairo::PdfSurface::new(595.0, 842.0, path)?;
    let cr = cairo::Context::new(&surface)?;

    // Header
    draw_label(&cr, 56.0, 48.0, "PAJVO SAMPLE VISUAL REGISTRATION FORM", 16.0, true);
    draw_label(
        &cr,
        56.0,
        72.0,
        "Visual-only PDF (no AcroForm fields): character rectangles, open combs, and dotted lines.",
        9.5,
        false,
    );

    // 1. Surname comb (14 character rectangles)
    draw_label(&cr, 56.0, 114.0, "1. Surname (one character per box):", 10.5, true);
    draw_comb(&cr, 56.0, 134.0, 14, 18.0, 22.0);

    // 2. Given name comb (12 character rectangles)
    draw_label(&cr, 56.0, 174.0, "2. Given Name:", 10.5, true);
    draw_comb(&cr, 56.0, 194.0, 12, 18.0, 22.0);

    // 3. Date of Birth (DD - MM - YYYY) + Postal Code on same row
    draw_label(&cr, 56.0, 236.0, "3. Date of Birth (DD / MM / YYYY):", 10.5, true);
    draw_comb(&cr, 56.0, 256.0, 2, 18.0, 22.0);
    draw_label(&cr, 97.0, 260.0, "/", 12.0, true);
    draw_comb(&cr, 110.0, 256.0, 2, 18.0, 22.0);
    draw_label(&cr, 151.0, 260.0, "/", 12.0, true);
    draw_comb(&cr, 164.0, 256.0, 4, 18.0, 22.0);

    draw_label(&cr, 310.0, 236.0, "4. Postal Code:", 10.5, true);
    draw_comb(&cr, 310.0, 256.0, 5, 18.0, 22.0);

    // 5. Open-top comb (8 cells)
    draw_label(&cr, 56.0, 304.0, "5. Reference Number (open-top comb):", 10.5, true);
    draw_open_comb(&cr, 56.0, 344.0, 8, 20.0, 10.0);

    // 6. Dotted lines (vector dashed strokes)
    draw_label(&cr, 56.0, 376.0, "6. Street Address:", 10.5, true);
    draw_dotted_line(&cr, 170.0, 535.0, 389.0);

    draw_label(&cr, 56.0, 416.0, "7. City & Country:", 10.5, true);
    draw_dotted_line(&cr, 170.0, 535.0, 429.0);

    // 8. Dotted line made of printed text periods ("...........")
    draw_label(&cr, 56.0, 456.0, "8. Email Address:", 10.5, true);
    draw_label(
        &cr,
        170.0,
        456.0,
        "........................................................................................",
        10.5,
        false,
    );

    // 9. Multi-line notes with dotted lines
    draw_label(&cr, 56.0, 502.0, "9. Additional Notes:", 10.5, true);
    draw_dotted_line(&cr, 56.0, 535.0, 538.0);
    draw_dotted_line(&cr, 56.0, 535.0, 568.0);

    cr.show_page()?;
    surface.finish();
    Ok(())
}
