use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gdk::{EventMask, ModifierType};
use gio::prelude::*;
use gtk::prelude::*;

use crate::analyzer::analyze_pdf;
use crate::exporter::export_filled_pdf;
use crate::fonts::{get_font, AVAILABLE_FONTS};
use crate::model::{DocumentModel, FieldKind, Rect};
use crate::poppler_ffi::PopplerDocument;
use crate::text_fit::{line_cursor_x, render_field_text};

const CANVAS_MARGIN: f64 = 28.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolMode {
    Select,
    AddComb,
    AddLine,
    AddText,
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
    drag_start: Option<(f64, f64)>,
    drag_current: Option<(f64, f64)>,
    cache: Option<PageCache>,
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
            drag_start: None,
            drag_current: None,
            cache: None,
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
    prev_btn: gtk::Button,
    next_btn: gtk::Button,
    page_label: gtk::Label,
    zoom_label: gtk::Label,
    font_combo: gtk::ComboBoxText,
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
    mode_select.set_tooltip_text(Some("Click any detected box or line and type"));

    let mode_comb = gtk::RadioButton::with_label_from_widget(&mode_select, "+ Comb");
    mode_comb.set_mode(false);
    mode_comb.set_tooltip_text(Some("Drag across a row of character rectangles to add a comb field"));

    let mode_line = gtk::RadioButton::with_label_from_widget(&mode_select, "+ Line");
    mode_line.set_mode(false);
    mode_line.set_tooltip_text(Some("Drag along a dotted or solid line to add a text line field"));

    let mode_text = gtk::RadioButton::with_label_from_widget(&mode_select, "+ Text");
    mode_text.set_mode(false);
    mode_text.set_tooltip_text(Some("Click anywhere on the page to place freeform text"));

    mode_box.pack_start(&mode_select, false, false, 0);
    mode_box.pack_start(&mode_comb, false, false, 0);
    mode_box.pack_start(&mode_line, false, false, 0);
    mode_box.pack_start(&mode_text, false, false, 0);
    tool_bar.pack_start(&mode_box, false, false, 0);

    let delete_field_btn = gtk::Button::with_label("Remove Field");
    delete_field_btn.set_sensitive(false);
    delete_field_btn.set_tooltip_text(Some("Remove the currently selected field"));
    tool_bar.pack_start(&delete_field_btn, false, false, 0);

    let hint_label = gtk::Label::new(Some(
        "Tip: Click a box or dotted line to type • Tab: next field • Ctrl+V: paste across boxes",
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
        prev_btn: prev_btn.clone(),
        next_btn: next_btn.clone(),
        page_label,
        zoom_label,
        font_combo: font_combo.clone(),
        overlay_toggle: overlay_toggle.clone(),
        status_label,
        delete_field_btn: delete_field_btn.clone(),
        mode_select: mode_select.clone(),
    };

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
                    if let Some(f) = m.active_field_mut() {
                        f.font_index = idx;
                    }
                }
            }
            refresh_status(&state, &ui);
            ui.drawing_area.queue_draw();
            ui.drawing_area.grab_focus();
        });
    }

    // Tool mode radio buttons
    for (btn, mode) in [
        (&mode_select, ToolMode::Select),
        (&mode_comb, ToolMode::AddComb),
        (&mode_line, ToolMode::AddLine),
        (&mode_text, ToolMode::AddText),
    ] {
        let state = state.clone();
        let ui = ui.clone();
        btn.connect_toggled(move |b| {
            if b.is_active() {
                state.borrow_mut().tool = mode;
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
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    m.remove_active_field();
                }
            }
            refresh_ui(&state, &ui);
            ui.drawing_area.grab_focus();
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

    // Canvas pointer motion (hover highlight + drag preview)
    {
        let state = state.clone();
        drawing_area.connect_motion_notify_event(move |da, ev| {
            let (wx, wy) = ev.position();
            let mut needs_redraw = false;
            {
                let mut st = state.borrow_mut();
                if let Some((px, py)) = widget_to_pdf(da, &st, wx, wy) {
                    if st.drag_start.is_some() {
                        st.drag_current = Some((px, py));
                        needs_redraw = true;
                    } else if st.tool == ToolMode::Select {
                        let new_hover = st.model.as_ref().and_then(|m| {
                            m.current_page_data().and_then(|p| {
                                p.fields
                                    .iter()
                                    .find(|f| f.hit_test(px, py).is_some())
                                    .map(|f| f.id)
                            })
                        });
                        if new_hover != st.hover_field_id {
                            st.hover_field_id = new_hover;
                            needs_redraw = true;
                        }
                    }
                }
            }
            if needs_redraw {
                da.queue_draw();
            }
            glib::Propagation::Proceed
        });
    }

    // Canvas button press
    {
        let state = state.clone();
        let ui = ui.clone();
        drawing_area.connect_button_press_event(move |da, ev| {
            if ev.button() != 1 {
                return glib::Propagation::Proceed;
            }
            da.grab_focus();
            let (wx, wy) = ev.position();
            let click_pdf = {
                let st = state.borrow();
                widget_to_pdf(da, &st, wx, wy)
            };
            let Some((px, py)) = click_pdf else {
                return glib::Propagation::Proceed;
            };

            let tool = state.borrow().tool;
            match tool {
                ToolMode::Select => {
                    {
                        let mut st = state.borrow_mut();
                        if let Some(m) = st.model.as_mut() {
                            let hit = m.current_page_data().and_then(|p| {
                                p.fields
                                    .iter()
                                    .find_map(|f| f.hit_test(px, py).map(|c| (f.id, c)))
                            });
                            if let Some((fid, cursor)) = hit {
                                m.active_field_id = Some(fid);
                                m.active_cursor = cursor;
                            } else {
                                m.active_field_id = None;
                                m.active_cursor = 0;
                            }
                        }
                    }
                    refresh_ui(&state, &ui);
                }
                ToolMode::AddComb | ToolMode::AddLine => {
                    let mut st = state.borrow_mut();
                    st.drag_start = Some((px, py));
                    st.drag_current = Some((px, py));
                    da.queue_draw();
                }
                ToolMode::AddText => {
                    {
                        let mut st = state.borrow_mut();
                        if let Some(m) = st.model.as_mut() {
                            let page_idx = m.current_page;
                            let page_w = m.current_page_data().map(|p| p.width).unwrap_or(595.0);
                            let id = m.add_field(
                                page_idx,
                                FieldKind::FreeText {
                                    x: px,
                                    baseline_y: py,
                                    max_width: (page_w - px - 24.0).max(60.0),
                                    font_size: 11.5,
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
            }
            glib::Propagation::Stop
        });
    }

    // Canvas button release (completes manual Comb or Line drag creation)
    {
        let state = state.clone();
        let ui = ui.clone();
        drawing_area.connect_button_release_event(move |da, ev| {
            if ev.button() != 1 {
                return glib::Propagation::Proceed;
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
                widget_to_pdf(da, &st, ev.position().0, ev.position().1)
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
            gdk::keys::constants::v | gdk::keys::constants::V => {
                let clipboard = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
                if let Some(text) = clipboard.wait_for_text() {
                    let mut changed = false;
                    {
                        let mut st = state.borrow_mut();
                        if let Some(m) = st.model.as_mut() {
                            let cursor = m.active_cursor;
                            if let Some(f) = m.active_field_mut() {
                                let new_cursor = f.insert_text(cursor, text.as_str());
                                m.active_cursor = new_cursor;
                                changed = true;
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
            if let Some(m) = st.model.as_mut() {
                m.active_field_id = None;
            }
        }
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

    match keyval {
        gdk::keys::constants::BackSpace => {
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    let c = m.active_cursor;
                    if let Some(f) = m.active_field_mut() {
                        let nc = f.backspace(c);
                        m.active_cursor = nc;
                    }
                }
            }
            refresh_status(state, ui);
            ui.drawing_area.queue_draw();
            return glib::Propagation::Stop;
        }
        gdk::keys::constants::Delete => {
            {
                let mut st = state.borrow_mut();
                if let Some(m) = st.model.as_mut() {
                    let c = m.active_cursor;
                    if let Some(f) = m.active_field_mut() {
                        f.delete_at(c);
                    }
                }
            }
            refresh_status(state, ui);
            ui.drawing_area.queue_draw();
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
                        let c = m.active_cursor;
                        if let Some(f) = m.active_field_mut() {
                            let nc = f.insert_text(c, s);
                            m.active_cursor = nc;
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
                            cr.set_source_rgb(0.11, 0.44, 0.85);
                            cr.set_line_width(1.2);
                            cr.move_to(cx, baseline_y - max_height * 0.8);
                            cr.line_to(cx, baseline_y + 1.0);
                            let _ = cr.stroke();
                        }
                        FieldKind::FreeText {
                            baseline_y,
                            font_size,
                            ..
                        } => {
                            let cx = line_cursor_x(cr, field, model.active_cursor);
                            cr.set_source_rgb(0.11, 0.44, 0.85);
                            cr.set_line_width(1.2);
                            cr.move_to(cx, baseline_y - font_size);
                            cr.line_to(cx, baseline_y + 2.0);
                            let _ = cr.stroke();
                        }
                        FieldKind::Comb { .. } => {}
                    }
                }
            }
        }
    }

    // Draw interactive drag preview when manually creating a comb or line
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
            cr.rectangle(*x_start, baseline_y - h, x_end - x_start, h + 1.0);
            let _ = cr.fill();

            cr.set_source_rgba(0.12, 0.62, 0.36, if is_active { 0.95 } else { 0.55 });
            cr.set_line_width(if is_active { 1.3 } else { 0.8 });
            cr.move_to(*x_start, *baseline_y + 0.5);
            cr.line_to(*x_end, *baseline_y + 0.5);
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

fn load_pdf_file(path: &Path, state: &Rc<RefCell<AppState>>, ui: &UiHandles) {
    match PopplerDocument::open(path) {
        Ok(poppler) => match analyze_pdf(path, &poppler) {
            Ok(pages) => {
                let model = DocumentModel::new(path.to_path_buf(), pages);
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
    let (has_doc, page_idx, n_pages, page_size, zoom, active_font, has_active, overlay_on) = {
        let st = state.borrow();
        if let Some(m) = st.model.as_ref() {
            let psize = m
                .current_page_data()
                .map(|p| (p.width, p.height))
                .unwrap_or((595.0, 842.0));
            let font_idx = m
                .active_field()
                .map(|f| f.font_index)
                .unwrap_or(m.default_font_index);
            (
                true,
                m.current_page,
                m.pages.len(),
                psize,
                st.zoom,
                font_idx,
                m.active_field_id.is_some(),
                m.show_overlay,
            )
        } else {
            (false, 0, 0, (595.0, 842.0), st.zoom, 0, false, true)
        }
    };

    ui.save_btn.set_sensitive(has_doc);
    ui.prev_btn.set_sensitive(has_doc && page_idx > 0);
    ui.next_btn.set_sensitive(has_doc && page_idx + 1 < n_pages);
    ui.delete_field_btn.set_sensitive(has_active);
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
    let st = state.borrow();
    let msg = match st.tool {
        ToolMode::AddComb => "Add Comb: Drag a rectangle over a row of character boxes".to_string(),
        ToolMode::AddLine => "Add Line: Drag horizontally along a dotted or solid line".to_string(),
        ToolMode::AddText => "Add Text: Click anywhere on the page to start typing".to_string(),
        ToolMode::Select => {
            if let Some(m) = st.model.as_ref() {
                if let Some(f) = m.active_field() {
                    let font = get_font(f.font_index);
                    match &f.kind {
                        FieldKind::Comb { boxes } => format!(
                            "{} — cell {} / {}  •  Font: {}",
                            f.kind_label(),
                            (m.active_cursor + 1).min(boxes.len()),
                            boxes.len(),
                            font.display_name
                        ),
                        _ => format!(
                            "{} — {} chars  •  Font: {}",
                            f.kind_label(),
                            f.grapheme_len(),
                            font.display_name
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
    let spin = gtk::SpinButton::with_range(2.0, 60.0, 1.0);
    spin.set_value(default_count as f64);
    spin.set_activates_default(true);

    content.pack_start(&label, false, false, 0);
    content.pack_start(&spin, false, false, 0);
    dialog.show_all();

    let resp = dialog.run();
    let count = spin.value_as_int().max(2) as usize;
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
