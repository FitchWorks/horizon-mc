# Reload transitions

Resource packs and content mods can define custom reload transitions in Horizon. They replace the static fade shown during resource pack `Done`, `F3+T`, server resource packs, shader compiles/toggles, and the Wave 2 startup catch-up screen (when you open a world or server before background loading finishes).

- **Off by default.** Custom transitions run only when **Options → Horizon Settings... → Extras... → Reload animation** (`reloadAnimation`) is **On**.
- **Pack screen prompt.** Selecting a resource or content-mod pack with `assets/horizon/transitions.json` while `Reload animation` is **Off** opens a confirmation dialog offering to turn it on. **No** (or Escape) leaves the pack unselected.
- **Scope.** Covers `ReloadOverlay` (resource/shader reloads) and the Wave 2 startup catch-up screen, not the initial boot wordmark or title screen.

## File layout

```text
my-transitions-pack/
  pack.mcmeta
  assets/
    horizon/
      transitions.json                      # weighted pool (stacks across packs unless replace: true)
      transitions/
        horizon_rise.json
        portal_passthrough.json
    mypack/
      transitions/
        custom_wipe.json                    # referenced as "mypack:custom_wipe"
      textures/gui/transitions/
        logo.png                            # auto-packed as "mypack:gui/transitions/logo"
        bar_empty.png
        bar_full.png
```

`HudAtlas` automatically packs PNGs under `assets/<namespace>/textures/gui/**`: a file at `assets/<ns>/textures/gui/foo/bar.png` is referenced as `"<ns>:gui/foo/bar"`. Keep sprites small (≤512 px) and use `rect` layers for solid fullscreen curtains.

Transition IDs use `<namespace>:<path>` matching `[a-z0-9._-]+:[a-z0-9._/-]+` with no `..` segments (omitting `<namespace>:` defaults to `horizon`), and resolve to `assets/<namespace>/transitions/<path>.json`.

Minimal `pack.mcmeta` for 26.4.1:

```json
{
  "pack": {
    "description": "Custom Horizon reload transitions",
    "min_format": [104, 0],
    "max_format": [104, 0]
  }
}
```

## Mini examples

### 1. Weighted random pool (`assets/horizon/transitions.json`)

```json
{
  "replace": false,
  "selection": "random_no_repeat",
  "entries": [
    { "id": "horizon:portal_passthrough", "weight": 2 },
    { "id": "mypack:custom_wipe", "weight": 1, "contexts": ["reload"] }
  ]
}
```

- `"weight"`: optional integer 1–1000 (defaults to 1); `0` disables the entry.
- `"replace": false` (default) appends to lower packs' entries; `"replace": true` replaces the pool with just this pack's entries.
- `"selection"`: `"random_no_repeat"` (default), `"random"`, `"sequential"`, or `"first"`.
- `"contexts"`: optional array of `"reload"`, `"shader"`, and/or `"startup"` (defaults to all three).

### 2. Simple curtain & brand-mark transition

```json
{
  "timing": {
    "enter_ms": 500,
    "min_dwell_ms": 180,
    "wait_for_full_bar": true,
    "full_hold_ms": 120,
    "bar_clear_ms": 600,
    "exit_ms": 1000
  },
  "bar": { "enter": [160, 420, "out_cubic"], "clear_ease": "out_cubic" },
  "layers": [
    {
      "type": "group",
      "exit": { "alpha": [1, 0, 0, 1000, "out_cubic"] },
      "children": [
        {
          "type": "rect", "color": "$background", "anchor": "top_left", "pivot": "top_left", "w": "100w", "h": "100h",
          "enter": { "alpha": [0, 1, 0, 300, "out_cubic"] }
        },
        {
          "type": "rect", "color": "$stem", "anchor": "horizon_top", "pivot": "bottom_left",
          "x": "-4u", "w": "2u", "h": "4u",
          "enter": { "scale_y": [0, 1, 100, 500, "out_cubic"] }
        },
        {
          "type": "rect", "color": "$accent", "anchor": "horizon_top", "pivot": "top",
          "w": "100w", "h": "1u",
          "enter": { "scale_x": [0, 1, 40, 350, "out_cubic"] }
        }
      ]
    }
  ]
}
```

### 3. Skinned PNG logo & PNG progress bar (`bar: false`, `clip_x`, flipbook `frames`)

```json
{
  "bar": false,
  "layers": [
    {
      "type": "rect", "color": "$background", "anchor": "top_left", "pivot": "top_left", "w": "100w", "h": "100h"
    },
    {
      "type": "sprite",
      "sprite": "mypack:gui/transitions/portal_swirl",
      "anchor": "center", "pivot": "center",
      "w": "8u", "h": "8u",
      "frames": { "count": 16, "bind": "progress" }
    },
    {
      "type": "group",
      "phases": ["enter", "hold", "bar_clear"],
      "enter": { "alpha": [0, 1, 160, 460, "out_cubic"] },
      "bar_clear": { "alpha": [1, 0, 0, 650, "out_cubic"] },
      "children": [
        {
          "type": "sprite",
          "sprite": "mypack:gui/transitions/bar_empty",
          "anchor": "bar", "pivot": "center",
          "w": "182px", "h": "10px"
        },
        {
          "type": "sprite",
          "sprite": "mypack:gui/transitions/bar_full",
          "anchor": "bar", "pivot": "left", "x": "-91px",
          "w": "182px", "h": "10px",
          "bind": { "clip_x": "progress" }
        }
      ]
    }
  ]
}
```

`clip_x` / `clip_y` crop box size and UV coordinates together, so textured bars reveal without stretching. For vanilla's hollow outline bar as rects, use `"border": { "width": "1px", "color": "$bar_border" }` with `"color": "$bar_background"`.

### 4. No overlay, progress bar only

```json
{
  "opaque_during_hold": false,
  "block_input": false,
  "timing": {
    "enter_ms": 150,
    "min_dwell_ms": 0,
    "wait_for_full_bar": false,
    "full_hold_ms": 0,
    "bar_clear_ms": 300,
    "exit_ms": 0
  },
  "bar": { "enter": [0, 150, "out_cubic"], "clear_ease": "out_cubic" },
  "layers": []
}
```

With `opaque_during_hold: false` and `block_input: false`, the world stays rendered and keyboard/mouse input stays live while resource staging runs in the background. (Shader pipeline swaps may still hitch on the single frame the new shader installs.)

## Reference

### Lifecycle phases

1. `enter` (`0..enter_ms`): animates in over the live world or menu.
2. `hold`: stays up until loading finishes and `min_total_ms` (or `enter_ms + min_dwell_ms`) elapses, plus optional `wait_for_full_bar` and `full_hold_ms`.
3. `bar_clear` (`0..bar_clear_ms`): fades out the built-in bar (and any layers targeting `bar_clear`).
4. `exit` (`0..exit_ms`): reveals the world or screen underneath.

Any property without a track in the current phase snaps back to the layer's base value. Author base geometry as the `hold` rest state, or restrict one-shot layers with `"phases": ["enter"]`. Stage text (such as `"Loading items"` on Wave 2 startup) only draws with the built-in bar enabled (`"bar": true` or an object).

### Layer types

Every layer accepts common fields: `anchor`, `pivot`, `x`, `y`, `w`, `h`, `alpha` (0–1), `phases`, `bind`, and phase track blocks (`enter`, `hold`, `bar_clear`, `exit`).

| `type` | Extra fields | Notes |
| --- | --- | --- |
| `"rect"` | `color`, `border` (`{ "width", "color" }`) | Solid or bordered rectangle; omit `color` for outline-only. |
| `"sprite"` | `sprite`, `tint`, `uv` (`[u0, v0, u1, v1]`), `frames` | Draws an atlas PNG under `textures/gui/**`. |
| `"group"` | `children` | Propagates `alpha`, `dx`, `dy`, and `zoom` to children — not `anchor`, `x`, `y`, `scale_x`, or `scale_y`. |
| `"logo_fills"` | — | Draws the engine-provided logo fills (used by the built-in static fade). |

### Units (`Dim`)

Dimensions are additive linear terms like `"-4u"`, `"100w"`, `"50h + 0.5u"`, or `"4lh - 4px"`:

| Unit | Meaning |
| --- | --- |
| `u` | Horizon logo grid unit: `max(1, floor(logoHeight / 6))` |
| `lh` | Logo area height: `min(w * 0.75, h) * 0.25` |
| `w` | Percentage of viewport GUI width (`100w` = full width) |
| `h` | Percentage of viewport GUI height (`50h` = half height) |
| `px` | GUI pixels (also the default for bare numbers) |

### Anchors & pivots

- **Anchors:** `top_left`, `top`, `top_right`, `left`, `center` (default), `right`, `bottom_left`, `bottom`, `bottom_right`, `horizon_top`, `horizon_bottom`, `bar` (`(cx, floor(0.8325 * h))`).
- **Pivots:** `top_left`, `top`, `top_right`, `left`, `center` (default), `right`, `bottom_left`, `bottom`, `bottom_right`.
- Always pair `"anchor": "top_left"` with `"pivot": "top_left"` on fullscreen curtains; `pivot` defaults to `"center"`.
- **Built-in Horizon mark layout:** `horizon_top` and `horizon_bottom` sit `1u` apart around screen center. Stems sit at `x: "-4u"` and `x: "2u"` (`w: "2u"`, `h: "4u"`, `anchor: "horizon_top"`, `pivot: "bottom_left"`); reflections mirror them from `anchor: "horizon_bottom"`, `pivot: "top_left"`.

### Color tokens

| Token | Resolves to |
| --- | --- |
| `$background` | Active overlay background (respects Monochrome Logo and mod style hooks) |
| `$stem` | Upper Horizon mark stem color (respects `LoadingOverlayStyle.logo`) |
| `$reflection` | Lower Horizon mark reflection color |
| `$accent` | Horizon line accent color |
| `$bar_background` | Progress bar interior track (transparent when unset) |
| `$bar_fill` | Progress bar fill color |
| `$bar_border` | Progress bar border color |
| `#RRGGBB` / `#AARRGGBB` | Literal hex color |

### Tracks, clips, and easings

- Animatable properties per phase (`enter`, `hold`, `bar_clear`, `exit`): `alpha`, `dx`, `dy`, `scale_x`, `scale_y`, `zoom` (`"clear"` dynamically clears the viewport; `"curve": "exp"` gives constant apparent speed), and `color`.
- Track forms: `[from, to, start_ms, end_ms, ease]`, `{ "from", "to", "at": [start_ms, end_ms], "ease", "curve" }`, or keyframe array `[{ "ms", "v", "ease" }, ...]`.
- Easings: `linear`, `in_quad`, `out_quad`, `in_out_quad`, `out_cubic`, `in_out_cubic`.
- Reusable clips: define named phase objects under top-level `"clips"` and reference them inside any layer phase with `"clip": "<name>"` and optional `"delay_ms": <ms>`.
- Bindings (`"bind"`): set `scale_x`, `scale_y`, `clip_x`, `clip_y`, or `alpha` to `"progress"`.
- Flipbook `"frames"` on `sprite`: `{ "count": N, "bind": "progress" }` or `{ "count": N, "frametime_ms": 50, "loop": true }`.
- Tracks clamp to their first keyframe before `start_ms` (and last keyframe after `end_ms`); for delayed bursts or particles, start `alpha` at `0` at `ms: 0` before jumping to visible alpha.

### Safety caps

Invalid files are logged and skipped without blocking pack loading.

| Limit | Cap |
| --- | --- |
| JSON file size | 256 KiB |
| Pool entries | 32 |
| Entry weight | 1–1000 (`0` disables the entry) |
| Layers per transition | 64 |
| Group nesting depth | 8 |
| Keyframes per track | 16 |
| `enter_ms` / `bar_clear_ms` | ≤ 1500 ms |
| `min_total_ms` / `exit_ms` | ≤ 2000 ms |
| `full_hold_ms` | ≤ 500 ms |

## Prompt for AI assistants

Paste or attach this document to your AI chat along with the prompt below, then fill in your theme or idea.

```text
Create a complete, ready-to-drop Horizon 26.4.1 reload-transitions resource pack
following the Horizon reload-transitions specification provided with this prompt.

Requirements:
- Output the full file tree and exact contents of:
  1. pack.mcmeta (min_format and max_format set to [104, 0])
  2. assets/horizon/transitions.json (weighted pool referencing your transitions)
  3. One or more files at assets/<namespace>/transitions/<name>.json
- Use pure "rect" layers by default so the pack works immediately with zero missing
  textures. Only use "sprite" layers if I explicitly ask for PNG art — and if I do,
  list the exact PNG file paths and pixel dimensions under assets/<namespace>/textures/gui/.
- Only use keys, units, anchors, pivots, color tokens, easings, and timing/layer caps
  defined in the provided specification. Do not invent unsupported properties.
- Pair "anchor": "top_left" with "pivot": "top_left" (or use "anchor": "center") on
  fullscreen curtains, because pivot defaults to "center".
- Put "anchor" on leaf layers, never on "group" (groups only propagate alpha, dx, dy,
  and zoom).
- Design each layer's base geometry as its "hold" rest state (untracked properties snap
  back to base values when a phase changes), or restrict one-shot layers with "phases".
- Ensure every JSON file is strictly valid (no trailing commas or comments) and verify
  all transition IDs match their file paths.

Theme / animation idea: [describe your transition here]
```
