<div align="center">

# Pajvo

**Fill visual PDF forms effortlessly — no interactive PDF metadata required.**

A fast, native GNOME / GTK 3 desktop application written in Rust and packaged with Nix.

[![License](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)
[![Built with Rust](https://img.shields.io/badge/Rust-2021-orange.svg)](Cargo.toml)
[![GTK 3](https://img.shields.io/badge/UI-GTK_3_%2F_GNOME-4a86cf.svg)](src/ui.rs)
[![Nix Packaged](https://img.shields.io/badge/Packaged_with-Nix-5277c3.svg)](flake.nix)

[Features](#why-pajvo) • [Live Demos](#interactive-editing--manual-tools) • [Try It Now](#try-it-in-30-seconds) • [User Guide](#user-guide) • [Shortcuts](#keyboard-shortcuts)

<br />

<img src="docs/assets/demo-fill-form.gif" alt="Pajvo automatically detecting character boxes, open combs, and dotted lines on a visual-only PDF form, filling them smoothly, and toggling field overlays off for print preview" width="900" />

*Auto-detecting character rectangles, open-top combs, and dotted lines on a visual-only PDF — then hiding field highlights to preview the print-ready result.*

</div>

---

## Why Pajvo?

Government, tax, postal, banking, and registration PDFs are often **purely visual** — flat vector drawings or scanned pages with rows of character boxes, dotted lines, and printed checkboxes, with **zero** interactive AcroForm fields. Filling them usually means printing and handwriting, or painstakingly nudging text boxes in a drawing editor.

**Pajvo solves this automatically.** Open any visual PDF form and Pajvo immediately detects its fields so you can click, press `Tab`, type naturally, and export a razor-sharp filled PDF without ever rasterizing the original pages.

### Highlights

| Capability | What Pajvo Does |
| :--- | :--- |
| **Automatic Visual Detection** | Detects closed character-box rows, open-top comb fields (`\|_\|_\|_\|`), single-cell boxes, vector dashed/dotted lines, text-period lines (`........`), standalone underlines, and checkboxes — with automatic raster fallback for scanned image-only PDFs. |
| **Exact Glyph-Ink Fitting** | Measures each glyph's real ink bounds so wide letters (`W`, `M`, `Q`), descenders (`g`, `y`), and diacritics (`á`, `Č`, `ğ`, `ü`, `Ł`) sit dead-center inside their boxes without touching a single border. |
| **Direct Field Manipulation** | Click to type or toggle crossmark checkboxes, drag any field to move (or nudge with `Alt+Arrows`), resize with 8 interactive handles, adjust per-field font size (`A−` / `Auto` / `A+`), and rely on full `Undo` / `Redo`. |
| **Curated Bundled Fonts** | 5 crisp fonts bundled via Nix (including monospaced and condensed options) so on-screen previews and exported PDFs match pixel-for-pixel. |
| **Non-Destructive Vector Export** | Stamps only your text and crossmarks onto the original PDF with embedded font subsets and atomic writes — preserving original vector sharpness and never overwriting your source file. |

---

## Precision Glyph Fitting

Character-box forms punish naive text rendering: wide letters collide with box walls, descenders clip bottom edges, and accented characters get cut off. Pajvo inspects each character's actual rendered ink bounding box to center and fit every glyph cleanly inside its cell across both monospaced and proportional fonts:

<div align="center">

<img src="docs/assets/glyph-centering.png" alt="Close-up at 235% zoom showing W, M, g, y, á, Č, ğ, I, Q, ü, Ł, -, 0, 9 centered cleanly inside character boxes in both Liberation Mono and Liberation Sans" width="640" />

*235% zoom close-up: **Liberation Mono** (top) and **Liberation Sans** (bottom) — wide glyphs, descenders, and international accents stay centered with comfortable breathing room.*

</div>

---

## Interactive Editing & Manual Tools

Need to tweak typography, add a checkmark, place a freeform note, or adjust an unusual layout? Everything is one click away in the header bar and compact tool strip — with live visual feedback and full undo/redo history:

<div align="center">

<img src="docs/assets/demo-editing-tools.gif" alt="Switching fonts live, adjusting per-field font size with A+ and Auto, adding an interactive checkbox crossmark and freeform text, dragging to reposition, and using Undo/Redo" width="900" />

*Switching curated fonts live, tuning font size (`A+` / `Auto`), placing an interactive `+ Check` crossmark and `+ Text` note, dragging to reposition, and stepping through `Undo` / `Redo`.*

</div>

---

## Try It in 30 Seconds

Pajvo includes a visual-only sample registration form ([`examples/sample_form.pdf`](examples/sample_form.pdf)) with closed character boxes, open-top combs, and both vector and text-period dotted lines — the exact form shown in the demos above.

### Run directly with Nix Flakes

```bash
# Run straight from GitHub
nix run github:adamglowacki/pajvo

# Or clone and open the included sample form
git clone https://github.com/adamglowacki/pajvo.git
cd pajvo
nix run -- examples/sample_form.pdf
```

### Build with classic Nix

```bash
nix-build
./result/bin/pajvo examples/sample_form.pdf
```

You can also launch Pajvo without arguments (`./result/bin/pajvo`) and open any PDF from the header bar (`Ctrl+O`).

### Development Shell & Tests

```bash
nix-shell --run 'cargo test'
```

---

## User Guide

### 1. Open & Inspect a Form

* Click **Open** in the header bar, press **`Ctrl+O`**, or pass a PDF path on the command line.
* Pajvo automatically analyzes every page and highlights detected fields:
  * **Blue boxes:** Character rectangle rows (comb fields) and open-top combs.
  * **Green bars:** Dotted, dashed, text-period (`......`), or solid text lines.
  * **Interactive boxes:** Detected checkboxes toggle a crisp `×` crossmark on click.
* The header subtitle displays the current filename and total detected field count.

### 2. Fill Fields Naturally

* **Character boxes (comb fields):** Click any box (or press **`Tab`**) and type — each character centers itself inside its cell and advances automatically. Paste multi-character strings (names, IDs, postal codes) with **`Ctrl+V`** to distribute them across consecutive boxes.
* **Text lines:** Click any green line and type normally; text sits cleanly above the baseline so descenders stay legible, and gently scales down if an entry exceeds the line width.
* **Checkboxes:** Click a checkbox (or press **`Space`** when selected) to toggle its crossmark on or off.

### 3. Customize Fonts & Per-Field Sizing

Pick from 5 bundled fonts in the header bar dropdown:

1. **Liberation Mono (Monospace)** *(default)*
2. **Liberation Sans**
3. **Liberation Serif**
4. **DejaVu Sans Condensed** *(great for narrow character boxes)*
5. **DejaVu Sans Mono (Monospace)**

Use **`A−`**, **`Auto`**, and **`A+`** (or **`Ctrl+[`** / **`Ctrl+]`**) to override the font size for the active field, or click the center size button to reset back to automatic sizing.

### 4. Manual Field Tools & Direct Manipulation

When a form has unusual geometry or you want to annotate the margins, use the secondary toolbar:

| Tool | How to Use |
| :--- | :--- |
| **Fill** | Default mode: click any field to type or toggle checkboxes; drag fields to move or drag their 8 handles to resize. |
| **+ Comb** | Drag a rectangle across a row of character boxes and confirm the cell count in the dialog. |
| **+ Line** | Drag horizontally along any dotted or solid line to create a text line field. |
| **+ Text** | Click or drag anywhere on the page to place freeform text. |
| **+ Check** | Click or drag over a box to place an interactive crossmark checkbox. |
| **↶ Undo / ↷ Redo** | Step backward or forward through typing, styling, geometry, and field changes. |
| **Delete Field** | Removes the selected field (you can also click the inline red **`×`** badge, right-click the field, or press **`Ctrl+Delete`**). |

### 5. Preview & Export

* Toggle **Fields** in the header bar to hide all highlights and inspect the clean, print-ready page.
* Navigate multi-page documents with **◀** / **▶**, and zoom with **−** / **+** (`Ctrl+-`, `Ctrl++`, `Ctrl+0`).
* Click **Export PDF** (`Ctrl+S`) to save `<original-name>-filled.pdf`. Your original PDF is never overwritten unless you explicitly choose to replace it, and fonts are embedded cleanly so the output renders identically in any viewer or printer.

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+O` | Open a PDF file |
| `Ctrl+S` | Export filled PDF |
| `Ctrl+Z` | Undo last edit or geometry change |
| `Ctrl+Shift+Z` / `Ctrl+Y` | Redo |
| `Tab` / `Shift+Tab` | Move to next / previous field (in reading order) |
| `Enter` | Move to the next field |
| `Left` / `Right` | Move one box or character left / right |
| `Home` / `End` | Jump to the start / end of the current field |
| `Backspace` | Delete previous character or clear previous box |
| `Delete` | Delete character at cursor or clear current box |
| `Ctrl+V` | Paste clipboard text (distributes across comb boxes) |
| `Ctrl+[` / `Ctrl+]` | Decrease / increase font size of active field |
| `Alt+Arrows` | Nudge active field by 1 pt (`Shift+Alt+Arrows` for 5 pt) |
| `Ctrl+Delete` / `Shift+Delete` | Delete the currently selected field |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` | Zoom in / zoom out / reset zoom to 100% |
| `Esc` | Cancel active tool or drag, or deselect current field |

---

<details>
<summary><strong>Tips for Best Results</strong></summary>

* **Narrow character boxes:** Switch the field's font to **DejaVu Sans Condensed** or **Liberation Mono (Monospace)** for maximum clarity in tight grids.
* **Scanned forms:** Pajvo automatically falls back to raster image analysis when a page has no vector lines. If a faint or low-contrast scan misses a field, draw it in seconds with **+ Comb**, **+ Line**, or **+ Check**.
* **Pixel-perfect alignment:** Use `Alt+Arrow` keys to nudge any field by 1 pt, and toggle **Fields** off to double-check visual alignment before exporting.

</details>

---

## License

Pajvo is licensed under the **Apache License, Version 2.0**. See [LICENSE](LICENSE) for details.
