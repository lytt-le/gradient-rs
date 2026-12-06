# gradient-rs

A native app for making smooth gradient wallpapers.

```
cargo run --release
```

## Drawing

Drag on the canvas to draw a gradient. Where you press is the start, where you release is the end, and the
line's length sets how wide the gradient is (for a radial gradient, its radius). Choose the shape and colours
for the next gradient in the toolbar first.

- **Shift** while dragging snaps the angle to 15° steps.
- Drag a selected gradient's end handles to reshape it, or drag the line between them to move it.
- **Ctrl**-drag always draws a new gradient, even when you start on top of an existing handle.
- Click a gradient's line to select it; click empty space or press **Esc** to deselect.
- **1–5** pick the shape: Linear, Radial, Angle, Reflected, Diamond.
- **H** hides the guide lines. **Del** deletes, **Ctrl+D** duplicates, **Ctrl+Z / Ctrl+Shift+Z** undo and redo.
- **Ctrl+E** exports, **Ctrl+S / Ctrl+O** save and open project files (`.json`).

Your work is autosaved to `~/.config/gradient-rs/autosave.json` and reopened on the next launch.

## Why there's no banding

Banding comes from quantisation, not compression (PNG is lossless). An 8-bit image has 256 levels per
channel, so a subtle gradient spread across 3840px changes level only every ~20–60px, and each step shows
up as a flat band.

Here the whole pipeline (stop interpolation, blending, grain) runs in 32-bit float. The image is
quantised exactly once, at the end, with triangular-PDF dither (±1 level of per-pixel noise). That turns
each hard step into noise far too fine to see, while the local average still matches the true colour.

- **PNG 8-bit, dithered** (default): best for wallpapers. It looks smooth on normal 8-bit displays, and
  every program can read it.
- **PNG 16-bit**: for further editing. Many wallpaper setters convert to 8-bit without dithering,
  which can bring the bands back on screen.

## Headless rendering

```
gradient --render project.json out.png [--16bit]
```
