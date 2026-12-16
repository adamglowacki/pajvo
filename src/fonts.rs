/// A curated font available in Pajvo (up to 5 fonts, including monospaced options).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontChoice {
    pub id: &'static str,
    pub display_name: &'static str,
    pub pango_family: &'static str,
    pub is_monospace: bool,
}

/// Curated list of 5 bundled fonts (provided by `liberation_ttf` and `dejavu_fonts` in Nix).
pub const AVAILABLE_FONTS: &[FontChoice] = &[
    FontChoice {
        id: "liberation-mono",
        display_name: "Liberation Mono (Monospace)",
        pango_family: "Liberation Mono",
        is_monospace: true,
    },
    FontChoice {
        id: "liberation-sans",
        display_name: "Liberation Sans",
        pango_family: "Liberation Sans",
        is_monospace: false,
    },
    FontChoice {
        id: "liberation-serif",
        display_name: "Liberation Serif",
        pango_family: "Liberation Serif",
        is_monospace: false,
    },
    FontChoice {
        id: "dejavu-sans-condensed",
        display_name: "DejaVu Sans Condensed",
        pango_family: "DejaVu Sans Condensed",
        is_monospace: false,
    },
    FontChoice {
        id: "dejavu-sans-mono",
        display_name: "DejaVu Sans Mono (Monospace)",
        pango_family: "DejaVu Sans Mono",
        is_monospace: true,
    },
];

pub fn get_font(index: usize) -> &'static FontChoice {
    AVAILABLE_FONTS
        .get(index)
        .unwrap_or(&AVAILABLE_FONTS[0])
}
