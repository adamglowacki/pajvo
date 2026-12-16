use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_int, c_uint, c_void};
use std::path::Path;
use std::ptr;

use anyhow::{anyhow, Context, Result};

use crate::model::Rect;

#[repr(C)]
struct PopplerDocumentRaw {
    _private: [u8; 0],
}

#[repr(C)]
struct PopplerPageRaw {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct PopplerRectangle {
    x1: c_double,
    y1: c_double,
    x2: c_double,
    y2: c_double,
}

#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *mut c_char,
}

extern "C" {
    fn poppler_document_new_from_file(
        uri: *const c_char,
        password: *const c_char,
        error: *mut *mut GError,
    ) -> *mut PopplerDocumentRaw;
    fn poppler_document_get_n_pages(document: *mut PopplerDocumentRaw) -> c_int;
    fn poppler_document_get_page(
        document: *mut PopplerDocumentRaw,
        index: c_int,
    ) -> *mut PopplerPageRaw;
    fn poppler_page_get_size(
        page: *mut PopplerPageRaw,
        width: *mut c_double,
        height: *mut c_double,
    );
    fn poppler_page_render(page: *mut PopplerPageRaw, cairo: *mut cairo::ffi::cairo_t);
    fn poppler_page_get_text(page: *mut PopplerPageRaw) -> *mut c_char;
    fn poppler_page_get_text_layout(
        page: *mut PopplerPageRaw,
        rectangles: *mut *mut PopplerRectangle,
        n_rectangles: *mut c_uint,
    ) -> c_int;
    fn g_object_unref(object: *mut c_void);
    fn g_free(mem: *mut c_void);
    fn g_error_free(error: *mut GError);
}

pub struct PopplerDocument {
    raw: *mut PopplerDocumentRaw,
}

impl PopplerDocument {
    pub fn open(path: &Path) -> Result<Self> {
        let abs = std::fs::canonicalize(path)
            .with_context(|| format!("Failed to resolve PDF path {}", path.display()))?;
        let uri = glib::filename_to_uri(&abs, None)
            .map_err(|e| anyhow!("Failed to convert path to URI: {}", e))?;
        let c_uri = CString::new(uri.as_str())?;
        let mut err: *mut GError = ptr::null_mut();
        let raw = unsafe { poppler_document_new_from_file(c_uri.as_ptr(), ptr::null(), &mut err) };
        if raw.is_null() {
            let msg = if !err.is_null() {
                let s = unsafe {
                    let msg_ptr = (*err).message;
                    let text = if !msg_ptr.is_null() {
                        CStr::from_ptr(msg_ptr).to_string_lossy().into_owned()
                    } else {
                        "Unknown Poppler error".to_string()
                    };
                    g_error_free(err);
                    text
                };
                s
            } else {
                "Unknown Poppler error".to_string()
            };
            return Err(anyhow!("Could not open PDF {}: {}", path.display(), msg));
        }
        Ok(Self { raw })
    }

    pub fn n_pages(&self) -> usize {
        let n = unsafe { poppler_document_get_n_pages(self.raw) };
        n.max(0) as usize
    }

    pub fn page(&self, index: usize) -> Option<PopplerPage> {
        let raw = unsafe { poppler_document_get_page(self.raw, index as c_int) };
        if raw.is_null() {
            None
        } else {
            Some(PopplerPage { raw })
        }
    }
}

impl Drop for PopplerDocument {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { g_object_unref(self.raw as *mut c_void) };
        }
    }
}

pub struct PopplerPage {
    raw: *mut PopplerPageRaw,
}

impl PopplerPage {
    pub fn size(&self) -> (f64, f64) {
        let mut w: c_double = 0.0;
        let mut h: c_double = 0.0;
        unsafe { poppler_page_get_size(self.raw, &mut w, &mut h) };
        (w, h)
    }

    pub fn render(&self, cr: &cairo::Context) {
        unsafe { poppler_page_render(self.raw, cr.to_raw_none()) };
    }

    /// Return `(char, Rect)` for each extracted text character on the page in top-left PDF points.
    pub fn text_layout(&self) -> Vec<(char, Rect)> {
        unsafe {
            let text_ptr = poppler_page_get_text(self.raw);
            if text_ptr.is_null() {
                return Vec::new();
            }
            let text = CStr::from_ptr(text_ptr).to_string_lossy().into_owned();
            g_free(text_ptr as *mut c_void);

            let mut rects_ptr: *mut PopplerRectangle = ptr::null_mut();
            let mut n_rects: c_uint = 0;
            let ok = poppler_page_get_text_layout(self.raw, &mut rects_ptr, &mut n_rects);
            if ok == 0 || rects_ptr.is_null() || n_rects == 0 {
                if !rects_ptr.is_null() {
                    g_free(rects_ptr as *mut c_void);
                }
                return Vec::new();
            }

            let slice = std::slice::from_raw_parts(rects_ptr, n_rects as usize);
            let result: Vec<(char, Rect)> = text
                .chars()
                .zip(slice.iter())
                .map(|(ch, r)| (ch, Rect::new(r.x1, r.y1, r.x2 - r.x1, r.y2 - r.y1)))
                .collect();
            g_free(rects_ptr as *mut c_void);
            result
        }
    }

    /// Render the page onto an offscreen grayscale buffer at `dpi` for raster fallback analysis.
    pub fn render_grayscale(&self, dpi: f64) -> Result<(usize, usize, Vec<u8>)> {
        let (pw, ph) = self.size();
        let scale = dpi / 72.0;
        let width = ((pw * scale).ceil() as i32).max(1);
        let height = ((ph * scale).ceil() as i32).max(1);

        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height)
            .map_err(|e| anyhow!("Cairo ImageSurface creation failed: {}", e))?;
        {
            let cr = cairo::Context::new(&surface)
                .map_err(|e| anyhow!("Cairo Context creation failed: {}", e))?;
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().map_err(|e| anyhow!("Cairo paint failed: {}", e))?;
            cr.scale(scale, scale);
            self.render(&cr);
        }
        surface.flush();
        let stride = surface.stride() as usize;
        let data = surface
            .data()
            .map_err(|e| anyhow!("Failed to read Cairo surface data: {}", e))?;

        let w = width as usize;
        let h = height as usize;
        let mut gray = vec![255u8; w * h];
        for y in 0..h {
            let row = &data[y * stride..y * stride + w * 4];
            for x in 0..w {
                // ARGB32 on little-endian is B, G, R, A
                let b = row[x * 4] as u32;
                let g = row[x * 4 + 1] as u32;
                let r = row[x * 4 + 2] as u32;
                let lum = (299 * r + 587 * g + 114 * b) / 1000;
                gray[y * w + x] = lum as u8;
            }
        }
        Ok((w, h, gray))
    }
}

impl Drop for PopplerPage {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { g_object_unref(self.raw as *mut c_void) };
        }
    }
}
