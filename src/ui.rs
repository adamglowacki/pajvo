use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gdk::{EventMask, ModifierType};
use gio::prelude::*;
use gtk::prelude::*;

use crate::analyzer::analyze_pdf;
use crate::exporter::export_filled_pdf;
use crate::fonts::{get_font, AVAILABLE_FONTS};
use crate::model::{DocumentModel, FieldKind, FormField, Rect, ResizeHandle, UndoSnapshot};
use crate::poppler_ffi::PopplerDocument;
use crate::text_fit::{
    field_base_font_size, line_cursor_x, render_field_text, MAX_FONT_SIZE, MIN_FONT_SIZE,
};

const CANVAS_MARGIN: f64 = 28.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolMode {
    Select,
    AddComb,
    AddLine,
    AddText,
    AddCheckbox,
}

struct MoveDragState {
    field_id: u64,
    start_pdf: (f64, f64),
    last_pdf: (f64, f64),
    start_snapshot: UndoSnapshot,
    moved: bool,
}

struct ResizeDragState {
    field_id: u64,
    handle: ResizeHandle,
    start_pdf: (f64, f64),
    orig_field: FormField,
    start_snapshot: UndoSnapshot,
    resized: bool,
}

struct PageCache {
    page_index: usize,
    zoom_key: i32,
    surface: cairo::ImageSurface,
}

struct AppState {
    poppler: Option<PopplerDocument>,
    model: Option<DocumentModel>,
    zoom: f64,
    tool: ToolMode,
    hover_field_id: Option<u64>,
    hover_handle: Option<ResizeHandle>,
    hover_delete_badge: bool,
    drag_start: Option<(f64, f64)>,
    drag_current: Option<(f64, f64)>,
    move_drag: Option<MoveDragState>,
    resize_drag: Option<ResizeDragState>,
    cache: Option<PageCache>,
    context_menu: Option<gtk::Menu>,
    updating_ui: bool,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            poppler: None,
            model: None,
            zoom: 1.35,
            tool: ToolMode::Select,
            hover_field_id: None,
            hover_handle: None,
            hover_delete_badge: false,
            drag_start: None,
            drag_current: None,
            move_drag: None,
            resize_drag: None,
            cache: None,
            context_menu: None,
            updating_ui: false,
        }
    }
}

#[derive(Clone)]
struct UiHandles {
    window: gtk::ApplicationWindow,
    header: gtk::HeaderBar,
    drawing_area: gtk::DrawingArea,
    save_btn: gtk::Button,
    undo_btn: gtk::Button,
    redo_btn: gtk::Button,
    prev_btn: gtk::Button,
    next_btn: gtk::Button,
    page_label: gtk::Label,
    zoom_label: gtk::Label,
    font_combo: gtk::ComboBoxText,
    font_size_dec_btn: gtk::Button,
    font_size_reset_btn: gtk::Button,
    font_size_inc_btn: gtk::Button,
    overlay_toggle: gtk::ToggleButton,
    status_label: gtk::Label,
    delete_field_btn: gtk::Button,
    mode_select: gtk::RadioButton,
}

pub fn run_app(initial_pdf: Option<PathBuf>) {
    let app = gtk::Application::new(Some("org.pajvo.Pajvo"), gio::ApplicationFlags::NON_UNIQUE);

    app.connect_activate(move |app| {
        build_ui(app, initial_pdf.clone());
    });

    // Pass only program name to GTK so our custom CLI path arg isn't rejected by GApplication.
    let args: Vec<String> = std::env::args().take(1).collect();
    app.run_with_args(&args);
}

fn build_ui(app: &gtk::Application, initial_pdf: Option<PathBuf>) {
    let window = gtk::ApplicationWindow::new(app);
    window.set_default_size(1180, 840);
    window.set_title("Pajvo");

    let header = gtk::HeaderBar::new();
    header.set_show_close_button(true);
    header.set_title(Some("Pajvo"));
    header.set_subtitle(Some("Visual PDF Form Filler"));
    window.set_titlebar(Some(&header));

    // Left controls: Open, Export PDF, Page navigation
    let open_btn = gtk::Button::with_label("Open");
    open_btn.set_tooltip_text(Some("Open a PDF file (Ctrl+O)"));
    header.pack_start(&open_btn);

    let save_btn = gtk::Button::with_label("Export PDF");
    save_btn.set_tooltip_text(Some("Save filled PDF (Ctrl+S)"));
    save_btn.style_context().add_class("suggested-action");
    save_btn.set_sensitive(false);
    header.pack_start(&save_btn);

    let nav_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    nav_box.style_context().add_class("linked");
    let prev_btn = gtk::Button::with_label("◀");
    prev_btn.set_tooltip_text(Some("Previous page"));
    prev_btn.set_sensitive(false);
    let page_label = gtk::Label::new(Some("0 / 0"));
    page_label.set_width_chars(7);
    let next_btn = gtk::Button::with_label("▶");
    next_btn.set_tooltip_text(Some("Next page"));
    next_btn.set_sensitive(false);
    nav_box.pack_start(&prev_btn, false, false, 0);
    nav_box.pack_start(&page_label, false, false, 4);
    nav_box.pack_start(&next_btn, false, false, 0);
    header.pack_start(&nav_box);

    // Right controls: Zoom, Overlay toggle, Tool modes, Curated Font Selector
    let zoom_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    zoom_box.style_context().add_class("linked");
    let zoom_out_btn = gtk::Button::with_label("−");
    zoom_out_btn.set_tooltip_text(Some("Zoom out (Ctrl+-)"));
    let zoom_label = gtk::Label::new(Some("135%"));
    zoom_label.set_width_chars(5);
    let zoom_in_btn = gtk::Button::with_label("+");
    zoom_in_btn.set_tooltip_text(Some("Zoom in (Ctrl++)"));
    zoom_box.pack_start(&zoom_out_btn, false, false, 0);
    zoom_box.pack_start(&zoom_label, false, false, 4);
    zoom_box.pack_start(&zoom_in_btn, false, false, 0);
    header.pack_end(&zoom_box);

    let overlay_toggle = gtk::ToggleButton::with_label("Fields");
    overlay_toggle.set_active(true);
    overlay_toggle.set_tooltip_text(Some("Show or hide detected form field outlines"));
    header.pack_end(&overlay_toggle);

    // Font size controls (linked A− / Auto / A+ buttons)
    let font_size_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    font_size_box.style_context().add_class("linked");
    let font_size_dec_btn = gtk::Button::with_label("A−");
    font_size_dec_btn.set_tooltip_text(Some("Decrease font size for active field (Ctrl+[)"));
    font_size_dec_btn.set_sensitive(false);
    let font_size_reset_btn = gtk::Button::with_label("Auto");
    font_size_reset_btn.set_tooltip_text(Some("Font size — click to reset to automatic"));
    font_size_reset_btn.set_sensitive(false);
    let font_size_inc_btn = gtk::Button::with_label("A+");
    font_size_inc_btn.set_tooltip_text(Some("Increase font size for active field (Ctrl+])"));
    font_size_inc_btn.set_sensitive(false);
    font_size_box.pack_start(&font_size_dec_btn, false, false, 0);
    font_size_box.pack_start(&font_size_reset_btn, false, false, 0);
    font_size_box.pack_start(&font_size_inc_btn, false, false, 0);
    header.pack_end(&font_size_box);

    // Font selector (up to 5 fonts, including monospaced)
    let font_combo = gtk::ComboBoxText::new();
    for f in AVAILABLE_FONTS {
        font_combo.append(Some(f.id), f.display_name);
    }
    font_combo.set_active(Some(0));
    font_combo.set_tooltip_text(Some("Select font for the active field and new entries"));
    header.pack_end(&font_combo);

    // Secondary compact toolbar for manual creation tools + field deletion
    let tool_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    tool_bar.set_margin_start(10);
    tool_bar.set_margin_end(10);
    tool_bar.set_margin_top(6);
    tool_bar.set_margin_bottom(6);

    let mode_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    mode_box.style_context().add_class("linked");

    let mode_select = gtk::RadioButton::with_label("Fill");
    mode_select.set_mode(false);
    mode_select.set_tooltip_text(Some("Click any field to type or toggle checkbox; drag to move"));

    let mode_comb = gtk::RadioButton::with_label_from_widget(&mode_select, "+ Comb");
    mode_comb.set_mode(false);
    mode_comb.set_tooltip_text(Some("Drag across a row of character rectangles to add a comb field"));

    let mode_line = gtk::RadioButton::with_label_from_widget(&mode_select, "+ Line");
    mode_line.set_mode(false);
    mode_line.set_tooltip_text(Some("Drag along a dotted or solid line to add a text line field"));

    let mode_text = gtk::RadioButton::with_label_from_widget(&mode_select, "+ Text");
    mode_text.set_mode(false);
    mode_text.set_tooltip_text(Some("Click or drag anywhere on the page to place freeform text"));

    let mode_checkbox = gtk::RadioButton::with_label_from_widget(&mode_select, "+ Check");
    mode_checkbox.set_mode(false);
    mode_checkbox.set_tooltip_text(Some("Click or drag over a checkbox to place a crossmark box"));

    mode_box.pack_start(&mode_select, false, false, 0);
    mode_box.pack_start(&mode_comb, false, false, 0);
    mode_box.pack_start(&mode_line, false, false, 0);
    mode_box.pack_start(&mode_text, false, false, 0);
    mode_box.pack_start(&mode_checkbox, false, false, 0);
    tool_bar.pack_start(&mode_box, false, false, 0);

    // Undo / Redo linked buttons
    let undo_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    undo_box.style_context().add_class("linked");
    let undo_btn = gtk::Button::with_label("↶ Undo");
    undo_btn.set_sensitive(false);
    undo_btn.set_tooltip_text(Some("Undo last action (Ctrl+Z)"));
    let redo_btn = gtk::Button::with_label("↷ Redo");
    redo_btn.set_sensitive(false);
    redo_btn.set_tooltip_text(Some("Redo last undone action (Ctrl+Shift+Z / Ctrl+Y)"));
    undo_box.pack_start(&undo_btn, false, false, 0);
    undo_box.pack_start(&redo_btn, false, false, 0);
    tool_bar.pack_start(&undo_box, false, false, 0);

    let delete_field_btn = gtk::Button::with_label("Delete Field");
    delete_field_btn.style_context().add_class("destructive-action");
    delete_field_btn.set_sensitive(false);
    delete_field_btn.set_tooltip_text(Some(
        "Delete the selected field (Ctrl+Delete, right-click, or click × on field)",
    ));
    tool_bar.pack_start(&delete_field_btn, false, false, 0);

    let hint_label = gtk::Label::new(Some(
        "Tip: Drag handles: resize • Drag/Alt+Arrows: move • × or Ctrl+Del: delete • Ctrl+Z: undo",
    ));
    hint_label.set_halign(gtk::Align::End);
    hint_label.style_context().add_class("dim-label");
    tool_bar.pack_end(&hint_label, true, true, 0);

    // Main scrollable PDF canvas
    let drawing_area = gtk::DrawingArea::new();
    drawing_area.set_can_focus(true);
    drawing_area.add_events(
        EventMask::BUTTON_PRESS_MASK
            | EventMask::BUTTON_RELEASE_MASK
            | EventMask::POINTER_MOTION_MASK
            | EventMask::KEY_PRESS_MASK,
    );

    let scrolled = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scrolled.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
    scrolled.add(&drawing_area);

    // Bottom status bar
    let status_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    status_bar.set_margin_start(10);
    status_bar.set_margin_end(10);
    status_bar.set_margin_top(4);
    status_bar.set_margin_bottom(4);
    let status_label = gtk::Label::new(Some("Ready — Open a PDF form to begin (Ctrl+O)"));
    status_label.set_halign(gtk::Align::Start);
    status_bar.pack_start(&status_label, true, true, 0);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    root.pack_start(&tool_bar, false, false, 0);
    root.pack_start(&gtk::Separator::new(gtk::Orientation::Horizontal), false, false, 0);
    root.pack_start(&scrolled, true, true, 0);
    root.pack_start(&gtk::Separator::new(gtk::Orientation::Horizontal), false, false, 0);
    root.pack_start(&status_bar, false, false, 0);
    window.add(&root);

    let state = Rc::new(RefCell::new(AppState::default()));
    let ui = UiHandles {
        window: window.clone(),
        header,
        drawing_area: drawing_area.clone(),
        save_btn,
        undo_btn: undo_btn.clone(),
        redo_btn: redo_btn.clone(),
        prev_btn: prev_btn.clone(),
        next_btn: next_btn.clone(),
        page_label,
        zoom_label,
        font_combo: font_combo.clone(),
        font_size_dec_btn: font_size_dec_btn.clone(),
        font_size_reset_btn: font_size_reset_btn.clone(),
        font_size_inc_btn: font_size_inc_btn.clone(),
        overlay_toggle: overlay_toggle.clone(),
        status_label,
        delete_field_btn: delete_field_btn.clone(),
        mode_select: mode_select.clone(),
    };

    // Wire Undo / Redo buttons
    {
        let state = state.clone();
        let ui = ui.clone();
        undo_btn.connect_clicked(move |_| {
            perform_undo(&state, &ui);
        });
    }
    {
        let state = state.clone();
        let ui = ui.clone();
        redo_btn.connect_clicked(move |_| {
            perform_redo(&state, &ui);
        });
    }

    // Wire Open button
    {
        let state = state.clone();
        let ui = ui.clone();
        open_btn.connect_clicked(move |_| {
            prompt_open_pdf(&state, &ui);
        });
    }

    // Wire Save / Export PDF button
    {
        let state = state.clone();
        let ui_clone = ui.clone();
        ui.save_btn.connect_clicked(move |_| {
            prompt_export_pdf(&state, &ui_clone);
        });
    }

    // Page navigation
    {
        let state = state.clone();
        let ui = ui.clone();
        prev_btn.connect_clicked(move |_| {
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    if m.current_page > 0 {
                        m.current_page -= 1;
                        m.active_field_id = None;
                        m.active_cursor = 0;
                    }
                }
                st.cache = None;
                st.move_drag = None;
                st.resize_drag = None;
            }
            refresh_ui(&state, &ui);
        });
    }
    {
        let state = state.clone();
        let ui = ui.clone();
        next_btn.connect_clicked(move |_| {
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    if m.current_page + 1 < m.pages.len() {
                        m.current_page += 1;
                        m.active_field_id = None;
                        m.active_cursor = 0;
                    }
                }
                st.cache = None;
                st.move_drag = None;
                st.resize_drag = None;
            }
            refresh_ui(&state, &ui);
        });
    }

    // Zoom controls
    {
        let state = state.clone();
        let ui = ui.clone();
        zoom_in_btn.connect_clicked(move |_| adjust_zoom(&state, &ui, 0.2));
    }
    {
        let state = state.clone();
        let ui = ui.clone();
        zoom_out_btn.connect_clicked(move |_| adjust_zoom(&state, &ui, -0.2));
    }

    // Overlay toggle
    {
        let state = state.clone();
        let ui = ui.clone();
        overlay_toggle.connect_toggled(move |btn| {
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    m.show_overlay = btn.is_active();
                }
            }
            ui.drawing_area.queue_draw();
        });
    }

    // Font combo selection
    {
        let state = state.clone();
        let ui = ui.clone();
        font_combo.connect_changed(move |combo| {
            let idx = combo.active().unwrap_or(0) as usize;
            {
                let mut st = state.borrow_mut();
                if st.updating_ui {
                    return;
                }
                if let Some(m) = st.model.as_mut() {
                    m.default_font_index = idx;
                    let needs_change = m.active_field().is_some_and(|f| f.font_index != idx);
                    if needs_change {
                        m.record_undo();
                        if let Some(f) = m.active_field_mut() {
                            f.font_index = idx;
                        }
                    }
                }
            }
            refresh_status(&state, &ui);
            ui.drawing_area.queue_draw();
            ui.drawing_area.grab_focus();
        });
    }

    // Font size controls
    {
        let state = state.clone();
        let ui = ui.clone();
        font_size_dec_btn.connect_clicked(move |_| adjust_font_size(&state, &ui, -1));
    }
    {
        let state = state.clone();
        let ui = ui.clone();
        font_size_reset_btn.connect_clicked(move |_| reset_font_size(&state, &ui));
    }
    {
        let state = state.clone();
        let ui = ui.clone();
        font_size_inc_btn.connect_clicked(move |_| adjust_font_size(&state, &ui, 1));
    }

    // Tool mode radio buttons
    for (btn, mode) in [
        (&mode_select, ToolMode::Select),
        (&mode_comb, ToolMode::AddComb),
        (&mode_line, ToolMode::AddLine),
        (&mode_text, ToolMode::AddText),
        (&mode_checkbox, ToolMode::AddCheckbox),
    ] {
        let state = state.clone();
        let ui = ui.clone();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                {
                    let mut st = state.borrow_mut();
                    st.tool = mode;
                    st.hover_handle = None;
                    st.hover_delete_badge = false;
                }
                if mode == ToolMode::Select {
                    set_canvas_cursor(&ui.drawing_area, None);
                } else {
                    set_canvas_cursor(&ui.drawing_area, Some("crosshair"));
                }
                refresh_status(&state, &ui);
                ui.drawing_area.grab_focus();
            }
        });
    }

    // Delete field button
    {
        let state = state.clone();
        let ui = ui.clone();
        delete_field_btn.connect_clicked(move |_| {
            delete_active_field(&state, &ui);
        });
    }

    // Canvas draw handler
    {
        let state = state.clone();
        drawing_area.connect_draw(move |da, cr| {
            draw_canvas(da, cr, &state);
            glib::Propagation::Proceed
        });
    }

    // Canvas pointer motion (field resizing + dragging + hover highlight + creation drag preview)
    {
        let state = state.clone();
        let ui = ui.clone();
        drawing_area.connect_motion_notify_event(move |da, ev| {
            let (wx, wy) = ev.position();
            let mut needs_redraw = false;
            let mut resized_live = false;
            let mut cursor_hint: Option<&'static str> = None;
            {
                let mut st = state.borrow_mut();
                if st.resize_drag.is_some() {
                    if let Some((px, py)) = widget_to_pdf_clamped(da, &st, wx, wy) {
                        let resize_op = st.resize_drag.as_mut().and_then(|rd| {
                            let dx = px - rd.start_pdf.0;
                            let dy = py - rd.start_pdf.1;
                            if !rd.resized && dx.hypot(dy) >= 1.5 {
                                rd.resized = true;
                            }
                            if rd.resized {
                                Some((rd.field_id, rd.handle, rd.orig_field.clone(), dx, dy))
                            } else {
                                None
                            }
                        });
                        if let Some((fid, handle, orig, dx, dy)) = resize_op {
                            cursor_hint = Some(resize_handle_cursor(handle));
                            if let Some(m) = st.model.as_mut() {
                                if let Some(f) = m.field_mut(fid) {
                                    f.resize_from(&orig, handle, dx, dy);
                                }
                            }
                            needs_redraw = true;
                            resized_live = true;
                        }
                    }
                } else if st.move_drag.is_some() {
                    if let Some((px, py)) = widget_to_pdf_clamped(da, &st, wx, wy) {
                        let drag_delta = st.move_drag.as_mut().and_then(|md| {
                            if !md.moved
                                && (px - md.start_pdf.0).hypot(py - md.start_pdf.1) >= 4.0
                            {
                                md.moved = true;
                            }
                            if md.moved {
                                let dx = px - md.last_pdf.0;
                                let dy = py - md.last_pdf.1;
                                md.last_pdf = (px, py);
                                Some((md.field_id, dx, dy))
                            } else {
                                None
                            }
                        });
                        if let Some((fid, dx, dy)) = drag_delta {
                            cursor_hint = Some("grabbing");
                            if let Some(m) = st.model.as_mut() {
                                if let Some(f) = m.field_mut(fid) {
                                    f.translate(dx, dy);
                                }
                            }
                            needs_redraw = true;
                        }
                    }
                } else if st.drag_start.is_some() {
                    cursor_hint = Some("crosshair");
                    if let Some((px, py)) = widget_to_pdf_clamped(da, &st, wx, wy) {
                        st.drag_current = Some((px, py));
                        needs_redraw = true;
                    }
                } else if st.tool == ToolMode::Select {
                    let zoom = st.zoom;
                    let (new_del, new_handle, new_hover) =
                        if let Some((px, py)) = widget_to_pdf(da, &st, wx, wy) {
                            let active_hit = st.model.as_ref().and_then(|m| {
                                let p = m.current_page_data()?;
                                let f = m.active_field()?;
                                if hit_test_delete_badge(f, p.width, p.height, zoom, px, py) {
                                    return Some((true, None));
                                }
                                if let Some(h) = hit_test_resize_handle(f, zoom, px, py) {
                                    return Some((false, Some(h)));
                                }
                                None
                            });
                            if let Some((is_del, h)) = active_hit {
                                (is_del, h, st.model.as_ref().and_then(|m| m.active_field_id))
                            } else {
                                let hover = st.model.as_ref().and_then(|m| {
                                    m.current_page_data().and_then(|p| {
                                        p.fields
                                            .iter()
                                            .find(|f| f.hit_test(px, py).is_some())
                                            .map(|f| f.id)
                                    })
                                });
                                (false, None, hover)
                            }
                        } else {
                            (false, None, None)
                        };

                    cursor_hint = if new_del {
                        Some("pointer")
                    } else if let Some(h) = new_handle {
                        Some(resize_handle_cursor(h))
                    } else if new_hover.is_some() {
                        Some("grab")
                    } else {
                        None
                    };

                    if new_del != st.hover_delete_badge
                        || new_handle != st.hover_handle
                        || new_hover != st.hover_field_id
                    {
                        st.hover_delete_badge = new_del;
                        st.hover_handle = new_handle;
                        st.hover_field_id = new_hover;
                        needs_redraw = true;
                    }
                } else {
                    cursor_hint = Some("crosshair");
                }
            }
            set_canvas_cursor(da, cursor_hint);
            if resized_live {
                refresh_status(&state, &ui);
            }
            if needs_redraw {
                da.queue_draw();
            }
            glib::Propagation::Proceed
        });
    }

    // Canvas button press (left click: select/move/resize/delete-badge/create; right click: context menu)
    {
        let state = state.clone();
        let ui = ui.clone();
        drawing_area.connect_button_press_event(move |da, ev| {
            da.grab_focus();
            let (wx, wy) = ev.position();
            let click_pdf = {
                let st = state.borrow();
                widget_to_pdf(da, &st, wx, wy)
            };
            let Some((px, py)) = click_pdf else {
                return glib::Propagation::Proceed;
            };

            // Right-click opens field context menu (Delete Field, Reset Font Size)
            if ev.button() == 3 {
                let hit = {
                    let st = state.borrow();
                    st.model.as_ref().and_then(|m| {
                        m.current_page_data().and_then(|p| {
                            // Prefer active field if overlapping, otherwise first hit field.
                            if let Some(active) = m.active_field() {
                                if active.hit_test(px, py).is_some() {
                                    return Some((active.id, active.grapheme_len()));
                                }
                            }
                            p.fields
                                .iter()
                                .find_map(|f| f.hit_test(px, py).map(|c| (f.id, c)))
                        })
                    })
                };
                if let Some((fid, cursor)) = hit {
                    {
                        let mut st = state.borrow_mut();
                        if let Some(m) = st.model.as_mut() {
                            m.active_field_id = Some(fid);
                            m.active_cursor = cursor;
                        }
                    }
                    refresh_ui(&state, &ui);
                    show_field_context_menu(&state, &ui, fid);
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }

            if ev.button() != 1 {
                return glib::Propagation::Proceed;
            }

            let tool = state.borrow().tool;
            match tool {
                ToolMode::Select => {
                    let mut deleted_via_badge = false;
                    {
                        let mut st = state.borrow_mut();
                        let zoom = st.zoom;

                        // 1. Check inline `×` delete badge on the currently active field.
                        let hit_delete_badge = st.model.as_ref().is_some_and(|m| {
                            m.current_page_data()
                                .zip(m.active_field())
                                .is_some_and(|(p, f)| {
                                    hit_test_delete_badge(f, p.width, p.height, zoom, px, py)
                                })
                        });
                        if hit_delete_badge {
                            if let Some(m) = st.model.as_mut() {
                                m.record_undo();
                                m.remove_active_field();
                            }
                            st.hover_delete_badge = false;
                            st.hover_handle = None;
                            st.move_drag = None;
                            st.resize_drag = None;
                            deleted_via_badge = true;
                        } else {
                            // 2. Check resize handles on the currently active field.
                            let hit_handle = st.model.as_ref().and_then(|m| {
                                let f = m.active_field()?;
                                let handle = hit_test_resize_handle(f, zoom, px, py)?;
                                Some((f.clone(), handle, m.snapshot()))
                            });
                            if let Some((orig_field, handle, start_snapshot)) = hit_handle {
                                st.resize_drag = Some(ResizeDragState {
                                    field_id: orig_field.id,
                                    handle,
                                    start_pdf: (px, py),
                                    orig_field,
                                    start_snapshot,
                                    resized: false,
                                });
                                st.move_drag = None;
                            } else {
                                // 3. Regular field hit test (preferring active field if overlapping).
                                let hit = st.model.as_ref().and_then(|m| {
                                    let p = m.current_page_data()?;
                                    if let Some(active) = m.active_field() {
                                        if let Some(c) = active.hit_test(px, py) {
                                            return Some((active.id, c));
                                        }
                                    }
                                    p.fields
                                        .iter()
                                        .find_map(|f| f.hit_test(px, py).map(|c| (f.id, c)))
                                });
                                if let Some((fid, cursor)) = hit {
                                    let start_snapshot = st.model.as_ref().map(|m| m.snapshot());
                                    if let Some(m) = st.model.as_mut() {
                                        m.active_field_id = Some(fid);
                                        m.active_cursor = cursor;
                                    }
                                    if let Some(snap) = start_snapshot {
                                        st.move_drag = Some(MoveDragState {
                                            field_id: fid,
                                            start_pdf: (px, py),
                                            last_pdf: (px, py),
                                            start_snapshot: snap,
                                            moved: false,
                                        });
                                    }
                                } else {
                                    if let Some(m) = st.model.as_mut() {
                                        m.active_field_id = None;
                                        m.active_cursor = 0;
                                    }
                                    st.move_drag = None;
                                }
                                st.resize_drag = None;
                            }
                        }
                    }
                    if deleted_via_badge {
                        set_canvas_cursor(da, None);
                    }
                    refresh_ui(&state, &ui);
                }
                ToolMode::AddComb | ToolMode::AddLine | ToolMode::AddText | ToolMode::AddCheckbox => {
                    let mut st = state.borrow_mut();
                    st.drag_start = Some((px, py));
                    st.drag_current = Some((px, py));
                    da.queue_draw();
                }
            }
            glib::Propagation::Stop
        });
    }

    // Canvas button release (completes field resize / move / checkbox click or manual field creation)
    {
        let state = state.clone();
        let ui = ui.clone();
        drawing_area.connect_button_release_event(move |da, ev| {
            if ev.button() != 1 {
                return glib::Propagation::Proceed;
            }
            let finished_resize = state.borrow_mut().resize_drag.take();
            if let Some(rd) = finished_resize {
                if rd.resized {
                    let mut st = state.borrow_mut();
                    if let Some(m) = st.model.as_mut() {
                        m.push_undo_snapshot(rd.start_snapshot);
                        m.resort_current_page_fields();
                    }
                }
                refresh_ui(&state, &ui);
                da.grab_focus();
                return glib::Propagation::Stop;
            }

            let finished_move = state.borrow_mut().move_drag.take();
            if let Some(md) = finished_move {
                {
                    let mut st = state.borrow_mut();
                    if let Some(m) = st.model.as_mut() {
                        if md.moved {
                            m.push_undo_snapshot(md.start_snapshot);
                            m.resort_current_page_fields();
                        } else {
                            let is_checkbox = m
                                .field_mut(md.field_id)
                                .is_some_and(|f| matches!(f.kind, FieldKind::Checkbox { .. }));
                            if is_checkbox {
                                m.push_undo_snapshot(md.start_snapshot);
                                if let Some(f) = m.field_mut(md.field_id) {
                                    f.toggle_checkbox();
                                }
                            }
                        }
                    }
                }
                refresh_ui(&state, &ui);
                da.grab_focus();
                return glib::Propagation::Stop;
            }

            let (start, tool) = {
                let mut st = state.borrow_mut();
                let s = st.drag_start.take();
                st.drag_current = None;
                (s, st.tool)
            };
            let Some((sx, sy)) = start else {
                return glib::Propagation::Proceed;
            };
            let end_pdf = {
                let st = state.borrow();
                widget_to_pdf_clamped(da, &st, ev.position().0, ev.position().1)
            };
            let Some((ex, ey)) = end_pdf else {
                da.queue_draw();
                return glib::Propagation::Proceed;
            };

            match tool {
                ToolMode::AddComb => {
                    let rect = Rect::new(sx.min(ex), sy.min(ey), (ex - sx).abs(), (ey - sy).abs());
                    if rect.width >= 20.0 && rect.height >= 10.0 {
                        let guessed = ((rect.width / rect.height).round() as i32).clamp(2, 40);
                        if let Some(count) = prompt_comb_box_count(&ui.window, guessed) {
                            let cell_w = rect.width / count as f64;
                            let boxes: Vec<Rect> = (0..count)
                                .map(|i| {
                                    Rect::new(
                                        rect.x + i as f64 * cell_w,
                                        rect.y,
                                        cell_w,
                                        rect.height,
                                    )
                                })
                                .collect();
                            {
                                let mut st = state.borrow_mut();
                                if let Some(m) = st.model.as_mut() {
                                    m.record_undo();
                                    let page_idx = m.current_page;
                                    let id = m.add_field(page_idx, FieldKind::Comb { boxes }, false);
                                    m.active_field_id = Some(id);
                                    m.active_cursor = 0;
                                }
                                st.tool = ToolMode::Select;
                            }
                            ui.mode_select.set_active(true);
                        }
                    }
                    refresh_ui(&state, &ui);
                }
                ToolMode::AddLine => {
                    let x0 = sx.min(ex);
                    let x1 = sx.max(ex);
                    let y = (sy + ey) * 0.5;
                    if x1 - x0 >= 20.0 {
                        {
                            let mut st = state.borrow_mut();
                            if let Some(m) = st.model.as_mut() {
                                m.record_undo();
                                let page_idx = m.current_page;
                                let id = m.add_field(
                                    page_idx,
                                    FieldKind::Line {
                                        x_start: x0,
                                        x_end: x1,
                                        baseline_y: y,
                                        max_height: 18.0,
                                    },
                                    false,
                                );
                                m.active_field_id = Some(id);
                                m.active_cursor = 0;
                            }
                            st.tool = ToolMode::Select;
                        }
                        ui.mode_select.set_active(true);
                    }
                    refresh_ui(&state, &ui);
                }
                ToolMode::AddText => {
                    let w = (ex - sx).abs();
                    let h = (ey - sy).abs();
                    {
                        let mut st = state.borrow_mut();
                        if let Some(m) = st.model.as_mut() {
                            m.record_undo();
                            let page_idx = m.current_page;
                            let page_w = m.current_page_data().map(|p| p.width).unwrap_or(595.0);
                            let (x, baseline_y, max_width, font_size) = if w >= 15.0 {
                                let sz = if h >= 10.0 {
                                    (h / 1.45).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
                                } else {
                                    11.5
                                };
                                let by = if h >= 10.0 {
                                    sy.min(ey) + sz * 1.15
                                } else {
                                    (sy + ey) * 0.5
                                };
                                (sx.min(ex), by, w.max(20.0), sz)
                            } else {
                                (
                                    ex,
                                    ey,
                                    (page_w - ex - 24.0).clamp(60.0, 220.0),
                                    11.5,
                                )
                            };
                            let id = m.add_field(
                                page_idx,
                                FieldKind::FreeText {
                                    x,
                                    baseline_y,
                                    max_width,
                                    font_size,
                                },
                                false,
                            );
                            m.active_field_id = Some(id);
                            m.active_cursor = 0;
                        }
                        st.tool = ToolMode::Select;
                    }
                    ui.mode_select.set_active(true);
                    refresh_ui(&state, &ui);
                }
                ToolMode::AddCheckbox => {
                    let w = (ex - sx).abs();
                    let h = (ey - sy).abs();
                    let rect = if w >= 6.0 && h >= 6.0 {
                        Rect::new(sx.min(ex), sy.min(ey), w, h)
                    } else {
                        Rect::new(ex - 7.0, ey - 7.0, 14.0, 14.0)
                    };
                    {
                        let mut st = state.borrow_mut();
                        if let Some(m) = st.model.as_mut() {
                            m.record_undo();
                            let page_idx = m.current_page;
                            let id = m.add_field(
                                page_idx,
                                FieldKind::Checkbox {
                                    rect,
                                    checked: true,
                                },
                                false,
                            );
                            m.active_field_id = Some(id);
                            m.active_cursor = 0;
                        }
                        st.tool = ToolMode::Select;
                    }
                    ui.mode_select.set_active(true);
                    refresh_ui(&state, &ui);
                }
                _ => {}
            }
            da.grab_focus();
            glib::Propagation::Stop
        });
    }

    // Window-level keyboard handling (shortcuts + direct typing into active form fields)
    {
        let state = state.clone();
        let ui = ui.clone();
        window.connect_key_press_event(move |_, ev| handle_key_press(ev, &state, &ui));
    }

    window.show_all();

    if let Some(path) = initial_pdf {
        load_pdf_file(&path, &state, &ui);
    }
}

fn handle_key_press(
    ev: &gdk::EventKey,
    state: &Rc<RefCell<AppState>>,
    ui: &UiHandles,
) -> glib::Propagation {
    let keyval = ev.keyval();
    let mods = ev.state();
    let ctrl = mods.contains(ModifierType::CONTROL_MASK);

    // Application shortcuts
    if ctrl {
        match keyval {
            gdk::keys::constants::o | gdk::keys::constants::O => {
                prompt_open_pdf(state, ui);
                return glib::Propagation::Stop;
            }
            gdk::keys::constants::s | gdk::keys::constants::S => {
                prompt_export_pdf(state, ui);
                return glib::Propagation::Stop;
            }
            gdk::keys::constants::z | gdk::keys::constants::Z => {
                if mods.contains(ModifierType::SHIFT_MASK) {
                    perform_redo(state, ui);
                } else {
                    perform_undo(state, ui);
                }
                return glib::Propagation::Stop;
            }
            gdk::keys::constants::y | gdk::keys::constants::Y => {
                perform_redo(state, ui);
                return glib::Propagation::Stop;
            }
            gdk::keys::constants::Delete => {
                delete_active_field(state, ui);
                return glib::Propagation::Stop;
            }
            gdk::keys::constants::v | gdk::keys::constants::V => {
                let clipboard = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
                if let Some(text) = clipboard.wait_for_text() {
                    let mut changed = false;
                    {
                        let mut st = state.borrow_mut();
                        if let Some(m) = st.model.as_mut() {
                            let snap = m.snapshot();
                            let cursor = m.active_cursor;
                            if let Some(f) = m.active_field_mut() {
                                let before_text = f.text.clone();
                                let before_kind = f.kind.clone();
                                let new_cursor = f.insert_text(cursor, text.as_str());
                                let mutated = f.text != before_text || f.kind != before_kind;
                                m.active_cursor = new_cursor;
                                if mutated {
                                    m.push_undo_snapshot(snap);
                                    changed = true;
                                }
                            }
                        }
                    }
                    if changed {
                        refresh_status(state, ui);
                        ui.drawing_area.queue_draw();
                        return glib::Propagation::Stop;
                    }
                }
            }
            gdk::keys::constants::plus | gdk::keys::constants::equal => {
                adjust_zoom(state, ui, 0.2);
                return glib::Propagation::Stop;
            }
            gdk::keys::constants::minus => {
                adjust_zoom(state, ui, -0.2);
                return glib::Propagation::Stop;
            }
            gdk::keys::constants::_0 => {
                {
                    let mut st = state.borrow_mut();
                    st.zoom = 1.0;
                    st.cache = None;
                }
                refresh_ui(state, ui);
                return glib::Propagation::Stop;
            }
            gdk::keys::constants::bracketleft => {
                adjust_font_size(state, ui, -1);
                return glib::Propagation::Stop;
            }
            gdk::keys::constants::bracketright => {
                adjust_font_size(state, ui, 1);
                return glib::Propagation::Stop;
            }
            _ => {}
        }
    }

    // Tab / Shift+Tab jumps between fields
    if keyval == gdk::keys::constants::Tab || keyval == gdk::keys::constants::ISO_Left_Tab {
        let forward = !mods.contains(ModifierType::SHIFT_MASK)
            && keyval != gdk::keys::constants::ISO_Left_Tab;
        let has_model = {
            let mut st = state.borrow_mut();
            if let Some(m) = st.model.as_mut() {
                m.cycle_active_field(forward);
                true
            } else {
                false
            }
        };
        if has_model {
            refresh_ui(state, ui);
            ui.drawing_area.grab_focus();
            return glib::Propagation::Stop;
        }
    }

    if keyval == gdk::keys::constants::Escape {
        {
            let mut st = state.borrow_mut();
            st.tool = ToolMode::Select;
            st.drag_start = None;
            st.drag_current = None;
            if let Some(rd) = st.resize_drag.take() {
                if let Some(m) = st.model.as_mut() {
                    m.restore_snapshot(rd.start_snapshot);
                }
            } else if let Some(md) = st.move_drag.take() {
                if md.moved {
                    if let Some(m) = st.model.as_mut() {
                        m.restore_snapshot(md.start_snapshot);
                    }
                }
            } else if let Some(m) = st.model.as_mut() {
                m.active_field_id = None;
            }
            st.hover_handle = None;
            st.hover_delete_badge = false;
        }
        set_canvas_cursor(&ui.drawing_area, None);
        ui.mode_select.set_active(true);
        refresh_ui(state, ui);
        return glib::Propagation::Stop;
    }

    // Editing keys when a field is active
    let has_active = state
        .borrow()
        .model
        .as_ref()
        .and_then(|m| m.active_field_id)
        .is_some();
    if !has_active {
        return glib::Propagation::Proceed;
    }

    // Shift+Delete removes the currently selected field
    if keyval == gdk::keys::constants::Delete && mods.contains(ModifierType::SHIFT_MASK) {
        delete_active_field(state, ui);
        return glib::Propagation::Stop;
    }

    // Alt + Arrow keys nudge the active field cleanly (Shift for 5 pt steps)
    let alt = mods.contains(ModifierType::MOD1_MASK);
    if alt && !ctrl {
        let step = if mods.contains(ModifierType::SHIFT_MASK) {
            5.0
        } else {
            1.0
        };
        let delta = match keyval {
            gdk::keys::constants::Up => Some((0.0, -step)),
            gdk::keys::constants::Down => Some((0.0, step)),
            gdk::keys::constants::Left => Some((-step, 0.0)),
            gdk::keys::constants::Right => Some((step, 0.0)),
            _ => None,
        };
        if let Some((dx, dy)) = delta {
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    m.record_undo();
                    if let Some(f) = m.active_field_mut() {
                        f.translate(dx, dy);
                    }
                    m.resort_current_page_fields();
                }
            }
            refresh_status(state, ui);
            ui.drawing_area.queue_draw();
            return glib::Propagation::Stop;
        }
    }

    match keyval {
        gdk::keys::constants::BackSpace => {
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    let snap = m.snapshot();
                    let c = m.active_cursor;
                    if let Some(f) = m.active_field_mut() {
                        let before_text = f.text.clone();
                        let before_kind = f.kind.clone();
                        let nc = f.backspace(c);
                        let mutated = f.text != before_text || f.kind != before_kind;
                        m.active_cursor = nc;
                        if mutated {
                            m.push_undo_snapshot(snap);
                        }
                    }
                }
            }
            refresh_status(state, ui);
            ui.drawing_area.queue_draw();
            return glib::Propagation::Stop;
        }
        gdk::keys::constants::Delete => {
            let mut deleted_field = false;
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    let is_empty_manual = m
                        .active_field()
                        .is_some_and(|f| !f.auto_detected && !f.has_content());
                    if is_empty_manual {
                        m.record_undo();
                        m.remove_active_field();
                        deleted_field = true;
                    } else {
                        let snap = m.snapshot();
                        let c = m.active_cursor;
                        if let Some(f) = m.active_field_mut() {
                            let before_text = f.text.clone();
                            let before_kind = f.kind.clone();
                            f.delete_at(c);
                            let mutated = f.text != before_text || f.kind != before_kind;
                            if mutated {
                                m.push_undo_snapshot(snap);
                            }
                        }
                    }
                }
            }
            if deleted_field {
                refresh_ui(state, ui);
            } else {
                refresh_status(state, ui);
                ui.drawing_area.queue_draw();
            }
            return glib::Propagation::Stop;
        }
        gdk::keys::constants::Left => {
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    m.active_cursor = m.active_cursor.saturating_sub(1);
                }
            }
            refresh_status(state, ui);
            ui.drawing_area.queue_draw();
            return glib::Propagation::Stop;
        }
        gdk::keys::constants::Right => {
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    let max_c = m.active_field().map(|f| f.max_cursor()).unwrap_or(0);
                    m.active_cursor = (m.active_cursor + 1).min(max_c);
                }
            }
            refresh_status(state, ui);
            ui.drawing_area.queue_draw();
            return glib::Propagation::Stop;
        }
        gdk::keys::constants::Home => {
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    m.active_cursor = 0;
                }
            }
            refresh_status(state, ui);
            ui.drawing_area.queue_draw();
            return glib::Propagation::Stop;
        }
        gdk::keys::constants::End => {
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    let end = m.active_field().map(|f| f.grapheme_len()).unwrap_or(0);
                    let max_c = m.active_field().map(|f| f.max_cursor()).unwrap_or(0);
                    m.active_cursor = end.min(max_c);
                }
            }
            refresh_status(state, ui);
            ui.drawing_area.queue_draw();
            return glib::Propagation::Stop;
        }
        gdk::keys::constants::Return | gdk::keys::constants::KP_Enter => {
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    m.cycle_active_field(true);
                }
            }
            refresh_ui(state, ui);
            return glib::Propagation::Stop;
        }
        _ => {}
    }

    // Printable Unicode character input
    if !ctrl && !mods.contains(ModifierType::MOD1_MASK) {
        if let Some(ch) = keyval.to_unicode() {
            if !ch.is_control() {
                let mut buf = [0u8; 4];
                let s = ch.encode_utf8(&mut buf);
                {
                    let mut st = state.borrow_mut();
                    if let Some(m) = st.model.as_mut() {
                        let snap = m.snapshot();
                        let c = m.active_cursor;
                        if let Some(f) = m.active_field_mut() {
                            let before_text = f.text.clone();
                            let before_kind = f.kind.clone();
                            let nc = f.insert_text(c, s);
                            let mutated = f.text != before_text || f.kind != before_kind;
                            m.active_cursor = nc;
                            if mutated {
                                m.push_undo_snapshot(snap);
                            }
                        }
                    }
                }
                refresh_status(state, ui);
                ui.drawing_area.queue_draw();
                return glib::Propagation::Stop;
            }
        }
    }

    glib::Propagation::Proceed
}

fn page_origin_in_widget(da: &gtk::DrawingArea, st: &AppState) -> Option<(f64, f64, f64, f64)> {
    let page = st.model.as_ref()?.current_page_data()?;
    let scaled_w = page.width * st.zoom;
    let scaled_h = page.height * st.zoom;
    let alloc = da.allocation();
    let ox = ((alloc.width() as f64 - scaled_w) * 0.5).max(CANVAS_MARGIN);
    let oy = CANVAS_MARGIN;
    Some((ox, oy, scaled_w, scaled_h))
}

fn widget_to_pdf(da: &gtk::DrawingArea, st: &AppState, wx: f64, wy: f64) -> Option<(f64, f64)> {
    let (ox, oy, scaled_w, scaled_h) = page_origin_in_widget(da, st)?;
    if wx < ox || wy < oy || wx > ox + scaled_w || wy > oy + scaled_h {
        return None;
    }
    Some(((wx - ox) / st.zoom, (wy - oy) / st.zoom))
}

fn widget_to_pdf_clamped(
    da: &gtk::DrawingArea,
    st: &AppState,
    wx: f64,
    wy: f64,
) -> Option<(f64, f64)> {
    let (ox, oy, scaled_w, scaled_h) = page_origin_in_widget(da, st)?;
    let cx = wx.clamp(ox, ox + scaled_w);
    let cy = wy.clamp(oy, oy + scaled_h);
    Some(((cx - ox) / st.zoom, (cy - oy) / st.zoom))
}

fn set_canvas_cursor(da: &gtk::DrawingArea, cursor_name: Option<&str>) {
    if let Some(win) = da.window() {
        let cursor = cursor_name.and_then(|name| {
            let display = win.display();
            gdk::Cursor::from_name(&display, name)
        });
        win.set_cursor(cursor.as_ref());
    }
}

fn resize_handle_cursor(handle: ResizeHandle) -> &'static str {
    match handle {
        ResizeHandle::NorthWest | ResizeHandle::SouthEast => "nwse-resize",
        ResizeHandle::NorthEast | ResizeHandle::SouthWest => "nesw-resize",
        ResizeHandle::East | ResizeHandle::West => "ew-resize",
        ResizeHandle::North | ResizeHandle::South => "ns-resize",
    }
}

fn field_resize_handles(field: &FormField, zoom: f64) -> Vec<(ResizeHandle, (f64, f64))> {
    let bb = field.bounding_rect();
    let sw = bb.width * zoom;
    let sh = bb.height * zoom;
    let mut handles = vec![
        (ResizeHandle::NorthWest, (bb.x, bb.y)),
        (ResizeHandle::NorthEast, (bb.right(), bb.y)),
        (ResizeHandle::SouthEast, (bb.right(), bb.bottom())),
        (ResizeHandle::SouthWest, (bb.x, bb.bottom())),
    ];
    if sh >= 18.0 {
        handles.push((ResizeHandle::West, (bb.x, bb.center_y())));
        handles.push((ResizeHandle::East, (bb.right(), bb.center_y())));
    }
    if sw >= 26.0 {
        handles.push((ResizeHandle::North, (bb.center_x(), bb.y)));
        handles.push((ResizeHandle::South, (bb.center_x(), bb.bottom())));
    }
    handles
}

fn hit_test_resize_handle(
    field: &FormField,
    zoom: f64,
    px: f64,
    py: f64,
) -> Option<ResizeHandle> {
    let hit_r = 6.5 / zoom;
    field_resize_handles(field, zoom)
        .into_iter()
        .filter_map(|(h, (hx, hy))| {
            let d = (px - hx).hypot(py - hy);
            if d <= hit_r {
                Some((h, d))
            } else {
                None
            }
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(h, _)| h)
}

fn delete_badge_center(field: &FormField, page_w: f64, page_h: f64, zoom: f64) -> (f64, f64) {
    let bb = field.bounding_rect();
    let r = 7.5 / zoom;
    let pad = 9.0 / zoom;
    let cx = (bb.right() + pad).clamp(r + 2.0 / zoom, (page_w - r - 2.0 / zoom).max(r));
    let cy = (bb.y - pad).clamp(r + 2.0 / zoom, (page_h - r - 2.0 / zoom).max(r));
    (cx, cy)
}

fn hit_test_delete_badge(
    field: &FormField,
    page_w: f64,
    page_h: f64,
    zoom: f64,
    px: f64,
    py: f64,
) -> bool {
    let (cx, cy) = delete_badge_center(field, page_w, page_h, zoom);
    let hit_r = 9.5 / zoom;
    (px - cx).hypot(py - cy) <= hit_r
}

fn draw_active_field_controls(
    cr: &cairo::Context,
    field: &FormField,
    page_w: f64,
    page_h: f64,
    zoom: f64,
    hover_handle: Option<ResizeHandle>,
    hover_delete_badge: bool,
) {
    let accent = match field.kind {
        FieldKind::Comb { .. } => (0.11, 0.44, 0.90),
        FieldKind::Line { .. } => (0.12, 0.62, 0.36),
        FieldKind::FreeText { .. } => (0.55, 0.30, 0.82),
        FieldKind::Checkbox { .. } => (0.85, 0.45, 0.10),
    };

    // Draw crisp resize handles sized in screen pixels so they stay comfortable at any zoom.
    let half = 3.5 / zoom;
    let lw = 1.2 / zoom;
    for (handle, (hx, hy)) in field_resize_handles(field, zoom) {
        let hovered = hover_handle == Some(handle);
        if hovered {
            cr.set_source_rgb(accent.0, accent.1, accent.2);
        } else {
            cr.set_source_rgb(1.0, 1.0, 1.0);
        }
        cr.rectangle(hx - half, hy - half, half * 2.0, half * 2.0);
        let _ = cr.fill_preserve();
        cr.set_source_rgb(accent.0, accent.1, accent.2);
        cr.set_line_width(lw);
        let _ = cr.stroke();
    }

    // Draw circular red `×` delete badge just outside the top-right corner of the active field.
    let (cx, cy) = delete_badge_center(field, page_w, page_h, zoom);
    let r = 7.5 / zoom;
    if hover_delete_badge {
        cr.set_source_rgba(0.92, 0.18, 0.18, 1.0);
    } else {
        cr.set_source_rgba(0.82, 0.22, 0.22, 0.92);
    }
    cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
    let _ = cr.fill_preserve();
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.set_line_width(1.2 / zoom);
    let _ = cr.stroke();

    let arm = 3.0 / zoom;
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.set_line_width(1.5 / zoom);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.move_to(cx - arm, cy - arm);
    cr.line_to(cx + arm, cy + arm);
    cr.move_to(cx + arm, cy - arm);
    cr.line_to(cx - arm, cy + arm);
    let _ = cr.stroke();
}

fn delete_active_field(state: &Rc<RefCell<AppState>>, ui: &UiHandles) {
    let mut deleted = false;
    {
        let mut st = state.borrow_mut();
        if let Some(m) = st.model.as_mut() {
            if m.active_field_id.is_some() {
                m.record_undo();
                deleted = m.remove_active_field();
            }
        }
        if deleted {
            st.hover_delete_badge = false;
            st.hover_handle = None;
            st.move_drag = None;
            st.resize_drag = None;
        }
    }
    if deleted {
        set_canvas_cursor(&ui.drawing_area, None);
        refresh_ui(state, ui);
    }
    ui.drawing_area.grab_focus();
}

fn perform_undo(state: &Rc<RefCell<AppState>>, ui: &UiHandles) {
    let mut changed = false;
    {
        let mut st = state.borrow_mut();
        st.move_drag = None;
        st.resize_drag = None;
        st.drag_start = None;
        st.drag_current = None;
        st.hover_handle = None;
        st.hover_delete_badge = false;
        if let Some(m) = st.model.as_mut() {
            let prev_page = m.current_page;
            if m.undo() {
                changed = true;
                if m.current_page != prev_page {
                    st.cache = None;
                }
            }
        }
    }
    if changed {
        set_canvas_cursor(&ui.drawing_area, None);
        refresh_ui(state, ui);
    }
    ui.drawing_area.grab_focus();
}

fn perform_redo(state: &Rc<RefCell<AppState>>, ui: &UiHandles) {
    let mut changed = false;
    {
        let mut st = state.borrow_mut();
        st.move_drag = None;
        st.resize_drag = None;
        st.drag_start = None;
        st.drag_current = None;
        st.hover_handle = None;
        st.hover_delete_badge = false;
        if let Some(m) = st.model.as_mut() {
            let prev_page = m.current_page;
            if m.redo() {
                changed = true;
                if m.current_page != prev_page {
                    st.cache = None;
                }
            }
        }
    }
    if changed {
        set_canvas_cursor(&ui.drawing_area, None);
        refresh_ui(state, ui);
    }
    ui.drawing_area.grab_focus();
}

fn show_field_context_menu(state: &Rc<RefCell<AppState>>, ui: &UiHandles, field_id: u64) {
    let (has_custom_size, is_checkbox) = {
        let st = state.borrow();
        st.model
            .as_ref()
            .and_then(|m| m.current_page_data())
            .and_then(|p| p.fields.iter().find(|f| f.id == field_id))
            .map(|f| (f.font_size.is_some(), matches!(f.kind, FieldKind::Checkbox { .. })))
            .unwrap_or((false, false))
    };

    let menu = gtk::Menu::new();

    if !is_checkbox && has_custom_size {
        let reset_item = gtk::MenuItem::with_label("Reset Font Size (Auto)");
        let state_c = state.clone();
        let ui_c = ui.clone();
        reset_item.connect_activate(move |_| {
            reset_font_size(&state_c, &ui_c);
        });
        menu.append(&reset_item);
    }

    let delete_item = gtk::MenuItem::with_label("Delete Field  (Ctrl+Delete)");
    {
        let state_c = state.clone();
        let ui_c = ui.clone();
        delete_item.connect_activate(move |_| {
            {
                let mut st = state_c.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    m.record_undo();
                    m.remove_field_by_id(field_id);
                }
                st.hover_delete_badge = false;
                st.hover_handle = None;
            }
            set_canvas_cursor(&ui_c.drawing_area, None);
            refresh_ui(&state_c, &ui_c);
            ui_c.drawing_area.grab_focus();
        });
    }
    menu.append(&delete_item);
    menu.show_all();
    menu.popup_at_pointer(None);
    state.borrow_mut().context_menu = Some(menu);
}

fn draw_canvas(da: &gtk::DrawingArea, cr: &cairo::Context, state: &Rc<RefCell<AppState>>) {
    let alloc = da.allocation();
    // Neutral GNOME canvas backdrop
    cr.set_source_rgb(0.86, 0.86, 0.85);
    let _ = cr.paint();

    let mut st = state.borrow_mut();
    let Some((ox, oy, scaled_w, scaled_h)) = page_origin_in_widget(da, &st) else {
        // Welcome message when no PDF is loaded
        let layout = pangocairo::functions::create_layout(cr);
        let mut desc = pango::FontDescription::new();
        desc.set_family("Liberation Sans");
        desc.set_absolute_size(16.0 * pango::SCALE as f64);
        layout.set_font_description(Some(&desc));
        layout.set_text("Open a visual PDF form to begin (Ctrl+O)");
        let (_, log) = layout.extents();
        let tw = log.width() as f64 / pango::SCALE as f64;
        let th = log.height() as f64 / pango::SCALE as f64;
        cr.set_source_rgb(0.35, 0.35, 0.38);
        cr.move_to(
            (alloc.width() as f64 - tw) * 0.5,
            (alloc.height() as f64 - th) * 0.5,
        );
        pangocairo::functions::show_layout(cr, &layout);
        return;
    };

    let current_page = st.model.as_ref().unwrap().current_page;
    let zoom = st.zoom;
    let zoom_key = (zoom * 1000.0).round() as i32;

    // Update cached Poppler page image if needed
    let cache_valid = st
        .cache
        .as_ref()
        .is_some_and(|c| c.page_index == current_page && c.zoom_key == zoom_key);
    if !cache_valid {
        if let Some(poppler) = st.poppler.as_ref() {
            if let Some(page) = poppler.page(current_page) {
                let w = (scaled_w.ceil() as i32).max(1);
                let h = (scaled_h.ceil() as i32).max(1);
                if let Ok(surf) = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h) {
                    if let Ok(pcr) = cairo::Context::new(&surf) {
                        pcr.set_source_rgb(1.0, 1.0, 1.0);
                        let _ = pcr.paint();
                        pcr.scale(zoom, zoom);
                        page.render(&pcr);
                    }
                    st.cache = Some(PageCache {
                        page_index: current_page,
                        zoom_key,
                        surface: surf,
                    });
                }
            }
        }
    }

    // Subtle page drop shadow
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.18);
    cr.rectangle(ox + 3.0, oy + 4.0, scaled_w, scaled_h);
    let _ = cr.fill();

    // Draw cached PDF page
    if let Some(cache) = st.cache.as_ref() {
        let _ = cr.set_source_surface(&cache.surface, ox, oy);
        let _ = cr.paint();
    }

    // Draw field overlays + filled text in PDF point space
    let _ = cr.save();
    cr.translate(ox, oy);
    cr.scale(zoom, zoom);

    if let Some(model) = st.model.as_ref() {
        if let Some(page) = model.current_page_data() {
            for field in &page.fields {
                let is_active = model.active_field_id == Some(field.id);
                let is_hover = st.hover_field_id == Some(field.id);

                if model.show_overlay || is_active || is_hover {
                    draw_field_chrome(cr, field, is_active, is_hover, model.active_cursor);
                }
                render_field_text(cr, field, (0.04, 0.06, 0.16));

                // Draw caret for active Line / FreeText field
                if is_active {
                    match &field.kind {
                        FieldKind::Line {
                            baseline_y,
                            max_height,
                            ..
                        } => {
                            let cx = line_cursor_x(cr, field, model.active_cursor);
                            let caret_h = field_base_font_size(field).max(max_height * 0.72);
                            cr.set_source_rgb(0.11, 0.44, 0.85);
                            cr.set_line_width(1.2);
                            cr.move_to(cx, baseline_y - 2.0 - caret_h);
                            cr.line_to(cx, baseline_y - 1.0);
                            let _ = cr.stroke();
                        }
                        FieldKind::FreeText { baseline_y, .. } => {
                            let cx = line_cursor_x(cr, field, model.active_cursor);
                            let sz = field_base_font_size(field);
                            cr.set_source_rgb(0.11, 0.44, 0.85);
                            cr.set_line_width(1.2);
                            cr.move_to(cx, baseline_y - sz);
                            cr.line_to(cx, baseline_y + 2.0);
                            let _ = cr.stroke();
                        }
                        FieldKind::Comb { .. } | FieldKind::Checkbox { .. } => {}
                    }
                }
            }

            // Draw resize handles and inline `×` delete badge on top of the active field.
            if let Some(active_field) = model.active_field() {
                draw_active_field_controls(
                    cr,
                    active_field,
                    page.width,
                    page.height,
                    zoom,
                    st.hover_handle,
                    st.hover_delete_badge,
                );
            }
        }
    }

    // Draw interactive drag preview when manually creating a comb, line, text box, or checkbox
    if let (Some((sx, sy)), Some((ex, ey))) = (st.drag_start, st.drag_current) {
        cr.set_source_rgba(0.11, 0.44, 0.85, 0.25);
        match st.tool {
            ToolMode::AddComb => {
                let r = Rect::new(sx.min(ex), sy.min(ey), (ex - sx).abs(), (ey - sy).abs());
                cr.rectangle(r.x, r.y, r.width, r.height);
                let _ = cr.fill_preserve();
                cr.set_source_rgb(0.11, 0.44, 0.85);
                cr.set_line_width(1.2);
                let _ = cr.stroke();
            }
            ToolMode::AddLine => {
                let y = (sy + ey) * 0.5;
                cr.set_source_rgb(0.13, 0.62, 0.36);
                cr.set_line_width(1.8);
                cr.move_to(sx.min(ex), y);
                cr.line_to(sx.max(ex), y);
                let _ = cr.stroke();
            }
            ToolMode::AddText => {
                let w = (ex - sx).abs();
                let h = (ey - sy).abs();
                let r = if w >= 15.0 {
                    let bh = if h >= 10.0 { h } else { 11.5 * 1.45 };
                    let by = if h >= 10.0 { sy.min(ey) } else { (sy + ey) * 0.5 - 11.5 * 1.15 };
                    Rect::new(sx.min(ex), by, w, bh)
                } else {
                    Rect::new(ex, ey - 11.5 * 1.15, 160.0, 11.5 * 1.45)
                };
                cr.set_source_rgba(0.55, 0.30, 0.82, 0.18);
                cr.rectangle(r.x, r.y, r.width, r.height);
                let _ = cr.fill_preserve();
                cr.set_source_rgb(0.55, 0.30, 0.82);
                cr.set_line_width(1.2);
                let _ = cr.stroke();
            }
            ToolMode::AddCheckbox => {
                let w = (ex - sx).abs();
                let h = (ey - sy).abs();
                let r = if w >= 6.0 && h >= 6.0 {
                    Rect::new(sx.min(ex), sy.min(ey), w, h)
                } else {
                    Rect::new(ex - 7.0, ey - 7.0, 14.0, 14.0)
                };
                cr.set_source_rgba(0.85, 0.45, 0.10, 0.22);
                cr.rectangle(r.x, r.y, r.width, r.height);
                let _ = cr.fill_preserve();
                cr.set_source_rgb(0.85, 0.45, 0.10);
                cr.set_line_width(1.2);
                let _ = cr.stroke();
            }
            _ => {}
        }
    }

    let _ = cr.restore();
}

fn draw_field_chrome(
    cr: &cairo::Context,
    field: &crate::model::FormField,
    is_active: bool,
    is_hover: bool,
    active_cursor: usize,
) {
    match &field.kind {
        FieldKind::Comb { boxes } => {
            for (i, b) in boxes.iter().enumerate() {
                let is_cell_focus = is_active && i == active_cursor.min(boxes.len().saturating_sub(1));
                if is_cell_focus {
                    cr.set_source_rgba(0.15, 0.50, 0.95, 0.22);
                } else if is_active {
                    cr.set_source_rgba(0.15, 0.50, 0.95, 0.09);
                } else if is_hover {
                    cr.set_source_rgba(0.15, 0.50, 0.95, 0.14);
                } else {
                    cr.set_source_rgba(0.15, 0.50, 0.95, 0.06);
                }
                cr.rectangle(b.x, b.y, b.width, b.height);
                let _ = cr.fill();

                if is_cell_focus {
                    cr.set_source_rgba(0.11, 0.44, 0.90, 0.95);
                    cr.set_line_width(1.4);
                } else if is_active || is_hover {
                    cr.set_source_rgba(0.15, 0.50, 0.95, 0.65);
                    cr.set_line_width(0.8);
                } else {
                    cr.set_source_rgba(0.15, 0.50, 0.95, 0.35);
                    cr.set_line_width(0.6);
                }
                cr.rectangle(b.x, b.y, b.width, b.height);
                let _ = cr.stroke();
            }
        }
        FieldKind::Line {
            x_start,
            x_end,
            baseline_y,
            max_height,
        } => {
            let h = *max_height;
            if is_active {
                cr.set_source_rgba(0.12, 0.65, 0.38, 0.14);
            } else if is_hover {
                cr.set_source_rgba(0.12, 0.65, 0.38, 0.12);
            } else {
                cr.set_source_rgba(0.12, 0.65, 0.38, 0.06);
            }
            cr.rectangle(*x_start, baseline_y - h, x_end - x_start, h);
            let _ = cr.fill();

            cr.set_source_rgba(0.12, 0.62, 0.36, if is_active { 0.95 } else { 0.55 });
            cr.set_line_width(if is_active { 1.3 } else { 0.8 });
            cr.move_to(*x_start, *baseline_y);
            cr.line_to(*x_end, *baseline_y);
            let _ = cr.stroke();
        }
        FieldKind::FreeText { .. } => {
            let b = field.bounding_rect();
            cr.set_source_rgba(0.55, 0.30, 0.82, if is_active { 0.14 } else { 0.06 });
            cr.rectangle(b.x, b.y, b.width, b.height);
            let _ = cr.fill();
            cr.set_source_rgba(0.55, 0.30, 0.82, if is_active { 0.9 } else { 0.45 });
            cr.set_line_width(0.8);
            cr.rectangle(b.x, b.y, b.width, b.height);
            let _ = cr.stroke();
        }
        FieldKind::Checkbox { rect, .. } => {
            let fill_alpha = if is_active {
                0.20
            } else if is_hover {
                0.15
            } else {
                0.08
            };
            cr.set_source_rgba(0.85, 0.45, 0.10, fill_alpha);
            cr.rectangle(rect.x, rect.y, rect.width, rect.height);
            let _ = cr.fill();

            cr.set_source_rgba(
                0.85,
                0.45,
                0.10,
                if is_active {
                    0.95
                } else if is_hover {
                    0.75
                } else {
                    0.50
                },
            );
            cr.set_line_width(if is_active { 1.4 } else { 0.8 });
            cr.rectangle(rect.x, rect.y, rect.width, rect.height);
            let _ = cr.stroke();
        }
    }
}

fn adjust_zoom(state: &Rc<RefCell<AppState>>, ui: &UiHandles, delta: f64) {
    {
        let mut st = state.borrow_mut();
        st.zoom = (st.zoom + delta).clamp(0.5, 3.5);
        st.cache = None;
    }
    refresh_ui(state, ui);
}

fn adjust_font_size(state: &Rc<RefCell<AppState>>, ui: &UiHandles, dir: i32) {
    {
        let mut st = state.borrow_mut();
        if let Some(m) = st.model.as_mut() {
            if let Some(f) = m.active_field() {
                if matches!(f.kind, FieldKind::Checkbox { .. }) {
                    return;
                }
                let cur = field_base_font_size(f);
                let step = if dir < 0 {
                    if cur <= 10.5 { 0.5 } else { 1.0 }
                } else if cur < 10.0 {
                    0.5
                } else {
                    1.0
                };
                let next = (((cur + dir as f64 * step) * 2.0).round() * 0.5)
                    .clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                if f.font_size != Some(next) {
                    m.record_undo();
                    if let Some(f_mut) = m.active_field_mut() {
                        f_mut.font_size = Some(next);
                    }
                }
            } else {
                let cur = m.default_font_size.unwrap_or(11.0);
                let step = if dir < 0 {
                    if cur <= 10.5 { 0.5 } else { 1.0 }
                } else if cur < 10.0 {
                    0.5
                } else {
                    1.0
                };
                let next = ((cur + dir as f64 * step) * 2.0).round() * 0.5;
                m.default_font_size = Some(next.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE));
            }
        }
    }
    refresh_ui(state, ui);
    ui.drawing_area.grab_focus();
}

fn reset_font_size(state: &Rc<RefCell<AppState>>, ui: &UiHandles) {
    {
        let mut st = state.borrow_mut();
        if let Some(m) = st.model.as_mut() {
            if m.active_field().is_some() {
                if m.active_field().is_some_and(|f| f.font_size.is_some()) {
                    m.record_undo();
                    if let Some(f) = m.active_field_mut() {
                        f.font_size = None;
                    }
                }
            } else {
                m.default_font_size = None;
            }
        }
    }
    refresh_ui(state, ui);
    ui.drawing_area.grab_focus();
}

fn format_pt(sz: f64) -> String {
    if (sz - sz.round()).abs() < 0.05 {
        format!("{} pt", sz.round() as i32)
    } else {
        format!("{:.1} pt", sz)
    }
}

fn load_pdf_file(path: &Path, state: &Rc<RefCell<AppState>>, ui: &UiHandles) {
    match PopplerDocument::open(path) {
        Ok(poppler) => match analyze_pdf(path, &poppler) {
            Ok(pages) => {
                let mut model = DocumentModel::new(path.to_path_buf(), pages);
                if let Ok(raw_bytes) = std::fs::read(path) {
                    model = model.with_source_bytes(raw_bytes);
                }
                let total_fields = model.total_detected_fields();
                let filename = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Document.pdf");
                ui.header.set_subtitle(Some(&format!(
                    "{} — {} fields detected",
                    filename, total_fields
                )));
                {
                    let mut st = state.borrow_mut();
                    st.poppler = Some(poppler);
                    st.model = Some(model);
                    st.cache = None;
                    st.hover_field_id = None;
                    st.hover_handle = None;
                    st.hover_delete_badge = false;
                    st.move_drag = None;
                    st.resize_drag = None;
                }
                refresh_ui(state, ui);
                ui.drawing_area.grab_focus();
            }
            Err(err) => show_error_dialog(&ui.window, "Failed to analyze PDF", &err.to_string()),
        },
        Err(err) => show_error_dialog(&ui.window, "Failed to open PDF", &err.to_string()),
    }
}

fn refresh_ui(state: &Rc<RefCell<AppState>>, ui: &UiHandles) {
    let (
        has_doc,
        page_idx,
        n_pages,
        page_size,
        zoom,
        active_font,
        has_active,
        overlay_on,
        can_size_font,
        font_size_label,
    ) = {
        let st = state.borrow();
        if let Some(m) = st.model.as_ref() {
            let psize = m
                .current_page_data()
                .map(|p| (p.width, p.height))
                .unwrap_or((595.0, 842.0));
            let active = m.active_field();
            let font_idx = active.map(|f| f.font_index).unwrap_or(m.default_font_index);
            let (can_size, size_lbl) = match active {
                Some(f) if matches!(f.kind, FieldKind::Checkbox { .. }) => {
                    (false, "—".to_string())
                }
                Some(f) => match f.font_size {
                    Some(sz) => (true, format_pt(sz)),
                    None => (true, format!("Auto ({})", format_pt(field_base_font_size(f)))),
                },
                None => match m.default_font_size {
                    Some(sz) => (true, format_pt(sz)),
                    None => (true, "Auto".to_string()),
                },
            };
            (
                true,
                m.current_page,
                m.pages.len(),
                psize,
                st.zoom,
                font_idx,
                m.active_field_id.is_some(),
                m.show_overlay,
                can_size,
                size_lbl,
            )
        } else {
            (
                false,
                0,
                0,
                (595.0, 842.0),
                st.zoom,
                0,
                false,
                true,
                false,
                "Auto".to_string(),
            )
        }
    };

    ui.save_btn.set_sensitive(has_doc);
    ui.prev_btn.set_sensitive(has_doc && page_idx > 0);
    ui.next_btn.set_sensitive(has_doc && page_idx + 1 < n_pages);
    ui.delete_field_btn.set_sensitive(has_active);
    ui.font_size_dec_btn.set_sensitive(can_size_font);
    ui.font_size_reset_btn.set_sensitive(can_size_font);
    ui.font_size_inc_btn.set_sensitive(can_size_font);
    ui.font_size_reset_btn.set_label(&font_size_label);
    ui.page_label.set_text(&if has_doc {
        format!("{} / {}", page_idx + 1, n_pages)
    } else {
        "0 / 0".to_string()
    });
    ui.zoom_label
        .set_text(&format!("{}%", (zoom * 100.0).round() as i32));

    {
        state.borrow_mut().updating_ui = true;
        ui.font_combo.set_active(Some(active_font as u32));
        ui.overlay_toggle.set_active(overlay_on);
        state.borrow_mut().updating_ui = false;
    }

    if has_doc {
        let req_w = (page_size.0 * zoom + CANVAS_MARGIN * 2.0).ceil() as i32;
        let req_h = (page_size.1 * zoom + CANVAS_MARGIN * 2.0).ceil() as i32;
        ui.drawing_area.set_size_request(req_w, req_h);
    }

    refresh_status(state, ui);
    ui.drawing_area.queue_draw();
}

fn refresh_status(state: &Rc<RefCell<AppState>>, ui: &UiHandles) {
    let (msg, can_undo, can_redo) = {
        let st = state.borrow();
        let can_undo = st.model.as_ref().is_some_and(|m| m.can_undo());
        let can_redo = st.model.as_ref().is_some_and(|m| m.can_redo());
        let msg = match st.tool {
            ToolMode::AddComb => "Add Comb: Drag a rectangle over a row of character boxes".to_string(),
            ToolMode::AddLine => "Add Line: Drag horizontally along a dotted or solid line".to_string(),
            ToolMode::AddText => "Add Text: Click or drag anywhere on the page to place text".to_string(),
            ToolMode::AddCheckbox => {
                "Add Check: Click or drag over a checkbox to place a crossmark".to_string()
            }
            ToolMode::Select => {
                if let Some(m) = st.model.as_ref() {
                    if let Some(f) = m.active_field() {
                        let font = get_font(f.font_index);
                        let size_desc = match f.font_size {
                            Some(sz) => format_pt(sz),
                            None => format!("Auto {}", format_pt(field_base_font_size(f))),
                        };
                        match &f.kind {
                            FieldKind::Comb { boxes } => format!(
                                "{} — cell {} / {}  •  Font: {} ({})  •  Handles: resize  •  × / Ctrl+Del: delete",
                                f.kind_label(),
                                (m.active_cursor + 1).min(boxes.len()),
                                boxes.len(),
                                font.display_name,
                                size_desc
                            ),
                            FieldKind::Checkbox { .. } => format!(
                                "{} — click or Space/X to toggle  •  Handles: resize  •  × / Ctrl+Del: delete",
                                f.kind_label()
                            ),
                            _ => format!(
                                "{} — {} chars  •  Font: {} ({})  •  Handles: resize  •  × / Ctrl+Del: delete",
                                f.kind_label(),
                                f.grapheme_len(),
                                font.display_name,
                                size_desc
                            ),
                        }
                    } else {
                        let count = m.current_page_data().map(|p| p.fields.len()).unwrap_or(0);
                        format!(
                            "Page {}: {} form fields ready — click a field or press Tab to begin filling",
                            m.current_page + 1,
                            count
                        )
                    }
                } else {
                    "Ready — Open a PDF form to begin (Ctrl+O)".to_string()
                }
            }
        };
        (msg, can_undo, can_redo)
    };
    ui.undo_btn.set_sensitive(can_undo);
    ui.redo_btn.set_sensitive(can_redo);
    ui.status_label.set_text(&msg);
}

fn prompt_open_pdf(state: &Rc<RefCell<AppState>>, ui: &UiHandles) {
    let dialog = gtk::FileChooserNative::new(
        Some("Open PDF Form"),
        Some(&ui.window),
        gtk::FileChooserAction::Open,
        Some("_Open"),
        Some("_Cancel"),
    );
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("PDF documents"));
    filter.add_mime_type("application/pdf");
    filter.add_pattern("*.pdf");
    dialog.add_filter(filter);

    if dialog.run() == gtk::ResponseType::Accept {
        if let Some(path) = dialog.filename() {
            load_pdf_file(&path, state, ui);
        }
    }
    dialog.destroy();
}

fn prompt_export_pdf(state: &Rc<RefCell<AppState>>, ui: &UiHandles) {
    let suggested = {
        let st = state.borrow();
        let Some(m) = st.model.as_ref() else {
            return;
        };
        let stem = m
            .pdf_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("form");
        format!("{}-filled.pdf", stem)
    };

    let dialog = gtk::FileChooserNative::new(
        Some("Export Filled PDF"),
        Some(&ui.window),
        gtk::FileChooserAction::Save,
        Some("_Save"),
        Some("_Cancel"),
    );
    dialog.set_current_name(&suggested);
    dialog.set_do_overwrite_confirmation(true);

    let filter = gtk::FileFilter::new();
    filter.set_name(Some("PDF documents"));
    filter.add_mime_type("application/pdf");
    filter.add_pattern("*.pdf");
    dialog.add_filter(filter);

    if dialog.run() == gtk::ResponseType::Accept {
        if let Some(out_path) = dialog.filename() {
            let res = {
                let st = state.borrow();
                st.model
                    .as_ref()
                    .map(|m| export_filled_pdf(m, &out_path))
            };
            if let Some(result) = res {
                match result {
                    Ok(()) => {
                        ui.status_label.set_text(&format!(
                            "Saved filled PDF to {}",
                            out_path.display()
                        ));
                    }
                    Err(err) => {
                        show_error_dialog(&ui.window, "Failed to export PDF", &err.to_string());
                    }
                }
            }
        }
    }
    dialog.destroy();
}

fn prompt_comb_box_count(parent: &gtk::ApplicationWindow, default_count: i32) -> Option<usize> {
    let dialog = gtk::Dialog::with_buttons(
        Some("Character Boxes"),
        Some(parent),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        &[
            ("_Cancel", gtk::ResponseType::Cancel),
            ("_Create", gtk::ResponseType::Ok),
        ],
    );
    dialog.set_default_response(gtk::ResponseType::Ok);

    let content = dialog.content_area();
    content.set_margin_start(14);
    content.set_margin_end(14);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_spacing(8);

    let label = gtk::Label::new(Some("Number of character rectangles in this comb:"));
    let spin = gtk::SpinButton::with_range(1.0, 60.0, 1.0);
    spin.set_value(default_count as f64);
    spin.set_activates_default(true);

    content.pack_start(&label, false, false, 0);
    content.pack_start(&spin, false, false, 0);
    dialog.show_all();

    let resp = dialog.run();
    let count = spin.value_as_int().max(1) as usize;
    dialog.close();

    if resp == gtk::ResponseType::Ok {
        Some(count)
    } else {
        None
    }
}

fn show_error_dialog(parent: &gtk::ApplicationWindow, title: &str, detail: &str) {
    let dlg = gtk::MessageDialog::new(
        Some(parent),
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
        gtk::MessageType::Error,
        gtk::ButtonsType::Ok,
        title,
    );
    dlg.set_secondary_text(Some(detail));
    dlg.run();
    dlg.close();
}
