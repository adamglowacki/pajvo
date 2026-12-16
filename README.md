# Pajvo User Manual

**Pajvo** is a graphical desktop application for filling visual PDF forms, built with GTK 3 (compatible with GNOME 3) and packaged with Nix.

Many PDF forms—such as printed or scanned government, tax, postal, and registration forms—contain no interactive PDF form metadata at all: they are purely visual pages with rows of character rectangles or dotted lines. Pajvo automatically detects these visual fields so you can type straight into them, keeps every character neatly centered inside its rectangle boundaries, and exports a crisp filled PDF without rasterizing the original document.

---

## Features at a Glance

* **Automatic visual form detection:** Detects closed character-box rows, open-top comb fields (`|_|_|_|`), dotted/dashed lines, text-dot lines (`......`), and standalone underlines—on both digital vector PDFs and scanned image-only PDFs.
* **Exact character-in-box fitting:** Measures each character's actual glyph ink bounds so every letter (including wide letters like `W`/`M`, descenders like `g`/`y`, and accented characters like `Á`/`Č`/`ğ`) fits comfortably inside its box without touching borders.
* **Curated bundled fonts:** Choose from 5 built-in fonts—including two monospaced options—bundled via Nix so on-screen preview and exported PDFs match identically.
* **Manual field tools:** Easily add custom character-box combs, text lines, or freeform text anywhere auto-detection misses a field.
* **Non-destructive PDF export:** Stamps only your filled text onto the original PDF with embedded font subsets, preserving original sharpness and layout.

---

## Building and Running

### Build with Nix (recommended)

```bash
nix-build
```

Run Pajvo (optionally passing a PDF file to open immediately):

```bash
./result/bin/pajvo
./result/bin/pajvo path/to/form.pdf
```

### Try the Included Sample Form

Pajvo includes a visual-only sample PDF form (`examples/sample_form.pdf`) containing character boxes, open-top combs, and dotted lines:

```bash
./result/bin/pajvo examples/sample_form.pdf
```

### Using Nix Flakes

```bash
nix build
nix run -- examples/sample_form.pdf
```

### Development Shell & Tests

```bash
nix-shell --run 'cargo test'
```

---

## Quick Start Guide

### 1. Open a PDF Form

* Click **Open** in the top-left header bar, press **`Ctrl+O`**, or launch Pajvo with a PDF path on the command line.
* Pajvo automatically scans each page and highlights detected fields:
  * **Blue boxes:** Character rectangle rows (comb fields).
  * **Green bars/underlines:** Dotted, dashed, or solid text lines.
* The window subtitle displays the opened filename and the total number of detected fields.

### 2. Fill Character Boxes (Comb Fields)

1. Click any rectangle in a detected row (or press **`Tab`** to move to the next field).
2. Start typing—each character is placed centered inside the active box and the cursor automatically advances to the next box.
3. **Fixing mistakes:**
   * Click any specific box to overwrite it directly.
   * Press **`Backspace`** to clear the previous box and step backward.
   * Press **`Delete`** to clear the current box without shifting later characters.
4. **Pasting text:** Press **`Ctrl+V`** to paste a string (such as an ID number, postal code, or name) across consecutive boxes starting at the active cell.

### 3. Fill Dotted Lines and Text Lines

1. Click on a detected line (highlighted in green) and type normally.
2. Text is aligned cleanly above the dotted/solid baseline so descenders remain legible.
3. If your entry is longer than the line, Pajvo gently scales the text so it stays within the line's horizontal bounds.

### 4. Choose a Font

Use the **font dropdown** in the top-right header bar to pick from 5 curated fonts:

1. **Liberation Mono (Monospace)** *(default)*
2. **Liberation Sans**
3. **Liberation Serif**
4. **DejaVu Sans Condensed** *(helpful for narrow character boxes)*
5. **DejaVu Sans Mono (Monospace)**

Selecting a font immediately updates the currently active field and becomes the default font for any new fields you add.

### 5. Add or Remove Fields Manually

If a form has unusual styling that automatic detection does not pick up, use the toolbar right below the header bar:

| Tool | How to Use |
| :--- | :--- |
| **Fill** | Default mode: click any field and type. |
| **+ Comb** | Click and drag a rectangle over a row of character boxes, release the mouse, and confirm the number of boxes in the dialog. |
| **+ Line** | Click and drag horizontally along any dotted or solid line to create a text line field. |
| **+ Text** | Click anywhere on the page to place a freeform text entry. |
| **Remove Field** | Deletes the currently selected field (works for both auto-detected and manually added fields). |

### 6. Preview Without Overlays & Navigate Pages

* Click **Fields** in the header bar to toggle field highlights on or off so you can preview how the finished page will look when printed.
* Use **◀** and **▶** in the header bar to move between pages of multi-page PDFs.
* Use **−** and **+** (or **`Ctrl+-`**, **`Ctrl++`**, **`Ctrl+0`**) to adjust zoom.

### 7. Export Your Filled PDF

1. Click **Export PDF** in the header bar (or press **`Ctrl+S`**).
2. Pick a destination file (defaults to `<original-name>-filled.pdf`) and click **Save**.
3. Your original PDF file is never overwritten unless you explicitly choose to replace it. The exported PDF embeds the exact fonts used on screen so it looks identical in any PDF viewer or printer.

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+O` | Open a PDF file |
| `Ctrl+S` | Export filled PDF |
| `Tab` / `Shift+Tab` | Move to next / previous field (in reading order) |
| `Enter` | Move to the next field |
| `Left` / `Right` | Move one box or character left / right |
| `Home` / `End` | Jump to the start / end of the current field |
| `Backspace` | Delete previous character or clear previous box |
| `Delete` | Delete character at cursor or clear current box |
| `Ctrl+V` | Paste clipboard text into the active field (distributes across boxes) |
| `Ctrl++` / `Ctrl+-` | Zoom in / zoom out |
| `Ctrl+0` | Reset zoom to 100% |
| `Esc` | Cancel current creation tool or deselect active field |

---

## Tips for Best Results

* **Narrow character boxes:** Switch the field's font to **DejaVu Sans Condensed** or **Liberation Mono (Monospace)** for maximum readability in tight boxes.
* **Scanned forms:** Pajvo automatically falls back to raster analysis when a page has no vector lines. If a low-contrast scan misses a field, switch to **+ Comb** or **+ Line** to draw it in seconds.
* **Checking alignment before printing:** Toggle **Fields** off in the header bar to inspect the clean page before clicking **Export PDF**.

---

## License

Pajvo is licensed under the **Apache License, Version 2.0**. See [LICENSE](LICENSE) for the full license text.
