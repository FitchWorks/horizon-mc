//! Scene evaluation and HUD batch emission for [`super::TransitionScene`].

use super::{BarMode, Dim, Layer, LayerKind, PhaseTracks, SpriteKey, TransitionScene};
use crate::{
    hud::{HudAtlas, HudBatch, Rect},
    level_loading::{
        LogoFill, OverlayPhase, TimingSpec, draw_bar, draw_styled_rect, faded, logo_layout,
    },
};
use mod_api::LoadingOverlayStyle;

#[derive(Clone, Copy)]
struct DrawCtx<'a> {
    vw: f32,
    vh: f32,
    cx: f32,
    cy: f32,
    unit: f32,
    lh: f32,
    line_top: f32,
    line_bottom: f32,
    z_clear: f32,
    phase: OverlayPhase,
    phase_ms: f32,
    elapsed_total_ms: f32,
    progress: f32,
    vanilla_alpha: bool,
    style: &'a LoadingOverlayStyle,
    logo: &'a [LogoFill],
}

#[derive(Clone, Copy)]
struct Inherited {
    alpha: f32,
    dx: f32,
    dy: f32,
    zoom: f32,
}

impl Default for Inherited {
    fn default() -> Self {
        Self {
            alpha: 1.0,
            dx: 0.0,
            dy: 0.0,
            zoom: 1.0,
        }
    }
}

pub(crate) fn portal_z_clear(w: f32, h: f32, unit: f32) -> f32 {
    let cy = ((h as i32) / 2) as f32;
    let line_top = ((h as i32) / 2 - (unit as i32) / 2) as f32;
    let line_bottom = line_top + unit;
    let top_dist = (cy - line_top).max(1.0);
    let bot_dist = (line_bottom - cy).max(1.0);
    (cy / top_dist)
        .max((h - cy) / bot_dist)
        .max((w * 0.5) / (2.0 * unit))
        * 1.02
}

pub(crate) fn span(t: f32, start: f32, end: f32) -> f32 {
    if end <= start {
        return if t >= end { 1.0 } else { 0.0 };
    }
    ((t - start) / (end - start)).clamp(0.0, 1.0)
}

pub(crate) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub(super) fn mix_argb(a: u32, b: u32, t: f32) -> u32 {
    let mut out = 0u32;
    for shift in [0, 8, 16, 24] {
        let ca = ((a >> shift) & 0xFF) as f32;
        let cb = ((b >> shift) & 0xFF) as f32;
        let v = lerp(ca, cb, t).round().clamp(0.0, 255.0) as u32;
        out |= v << shift;
    }
    out
}

fn phase_ms(phase: OverlayPhase, timing: TimingSpec) -> f32 {
    match phase {
        OverlayPhase::Enter { elapsed_ms } => elapsed_ms,
        OverlayPhase::Hold => 0.0,
        OverlayPhase::BarClear { t } => t * timing.bar_clear_ms as f32,
        OverlayPhase::Exit { t } => t * timing.exit_ms as f32,
    }
}

fn active_tracks(layer: &Layer, phase: OverlayPhase) -> Option<&PhaseTracks> {
    match phase {
        OverlayPhase::Enter { .. } => layer.enter.as_ref(),
        OverlayPhase::Hold => layer.hold.as_ref(),
        OverlayPhase::BarClear { .. } => layer.bar_clear.as_ref(),
        OverlayPhase::Exit { .. } => layer.exit.as_ref(),
    }
}

fn to_u8_alpha(alpha: f32, ceil_mode: bool) -> u8 {
    let a = f64::from(alpha.clamp(0.0, 1.0)) * 255.0;
    if ceil_mode {
        a.ceil() as u8
    } else {
        a.round() as u8
    }
}

pub(crate) fn draw_scene(
    scene: &TransitionScene,
    timing: TimingSpec,
    phase: OverlayPhase,
    elapsed_total_ms: f32,
    progress: f32,
    bar_alpha: Option<u8>,
    batch: &mut HudBatch,
    atlas: &HudAtlas,
    style: &LoadingOverlayStyle,
    logo: &[LogoFill],
    line: &str,
) {
    let (vw, vh) = (batch.width, batch.height);
    let (_, _, half_width, logo_height) = logo_layout(vw, vh);
    let cx = ((vw as i32) / 2) as f32;
    let cy = ((vh as i32) / 2) as f32;
    let unit = (logo_height / 6).max(1) as f32;
    let line_top = ((vh as i32) / 2 - (unit as i32) / 2) as f32;
    let line_bottom = line_top + unit;
    let ctx = DrawCtx {
        vw,
        vh,
        cx,
        cy,
        unit,
        lh: logo_height as f32,
        line_top,
        line_bottom,
        z_clear: portal_z_clear(vw, vh, unit),
        phase,
        phase_ms: phase_ms(phase, timing),
        elapsed_total_ms,
        progress: progress.clamp(0.0, 1.0),
        vanilla_alpha: scene.vanilla_alpha_rounding,
        style,
        logo,
    };
    let inh = Inherited::default();
    for layer in &scene.layers {
        draw_layer(layer, inh, &ctx, batch, atlas);
    }
    if matches!(scene.bar, BarMode::Default(_))
        && let Some(alpha) = bar_alpha
    {
        draw_bar(batch, atlas, half_width, ctx.progress, style, alpha, line);
    }
}

fn draw_layer(
    layer: &Layer,
    inh: Inherited,
    ctx: &DrawCtx<'_>,
    batch: &mut HudBatch,
    atlas: &HudAtlas,
) {
    if !layer.phases.contains(ctx.phase) {
        return;
    }
    let tracks = active_tracks(layer, ctx.phase);
    let mut local_alpha = layer.alpha;
    let mut local_dx = 0.0;
    let mut local_dy = 0.0;
    let mut scale_x = 1.0;
    let mut scale_y = 1.0;
    let mut local_zoom = 1.0;
    if let Some(tr) = tracks {
        if let Some(a) = tr.alpha.as_ref().and_then(|t| t.sample(ctx.phase_ms)) {
            local_alpha *= a;
        }
        if let Some(d) = tr
            .dx
            .as_ref()
            .and_then(|t| t.sample(ctx.phase_ms, ctx.vw, ctx.vh, ctx.unit, ctx.lh))
        {
            local_dx = d;
        }
        if let Some(d) = tr
            .dy
            .as_ref()
            .and_then(|t| t.sample(ctx.phase_ms, ctx.vw, ctx.vh, ctx.unit, ctx.lh))
        {
            local_dy = d;
        }
        if let Some(s) = tr.scale_x.as_ref().and_then(|t| t.sample(ctx.phase_ms)) {
            scale_x = s;
        }
        if let Some(s) = tr.scale_y.as_ref().and_then(|t| t.sample(ctx.phase_ms)) {
            scale_y = s;
        }
        if let Some(z) = tr
            .zoom
            .as_ref()
            .and_then(|z| z.track.sample(ctx.phase_ms, ctx.z_clear, z.curve))
        {
            local_zoom = z;
        }
    }
    if layer.bind.alpha {
        local_alpha *= ctx.progress;
    }
    if layer.bind.scale_x {
        scale_x *= ctx.progress;
    }
    if layer.bind.scale_y {
        scale_y *= ctx.progress;
    }

    let eff_alpha = (inh.alpha * local_alpha).clamp(0.0, 1.0);
    if eff_alpha <= 0.001 {
        return;
    }
    let eff = Inherited {
        alpha: eff_alpha,
        dx: inh.dx + local_dx,
        dy: inh.dy + local_dy,
        zoom: inh.zoom * local_zoom,
    };

    if let LayerKind::Group { children } = &layer.kind {
        for child in children {
            draw_layer(child, eff, ctx, batch, atlas);
        }
        return;
    }

    if let LayerKind::LogoFills = layer.kind {
        let logo_alpha = if ctx.vanilla_alpha {
            (eff.alpha * 255.0) as u8
        } else {
            to_u8_alpha(eff.alpha, false)
        };
        if logo_alpha == 0 {
            return;
        }
        for fill in ctx.logo {
            let ([x, y, rw, rh], color) = *fill;
            let rect = [
                ctx.cx + (x as f32 + eff.dx - ctx.cx) * eff.zoom,
                ctx.cy + (y as f32 + eff.dy - ctx.cy) * eff.zoom,
                rw as f32 * eff.zoom,
                rh as f32 * eff.zoom,
            ];
            draw_styled_rect(batch, atlas, ctx.style, rect, color, logo_alpha);
        }
        return;
    }

    let (ax, ay) = layer
        .anchor
        .resolve(ctx.vw, ctx.vh, ctx.line_top, ctx.line_bottom);
    let (px_f, py_f) = layer.pivot.factors();
    let ox = layer.x.eval(ctx.vw, ctx.vh, ctx.unit, ctx.lh);
    let oy = layer.y.eval(ctx.vw, ctx.vh, ctx.unit, ctx.lh);
    let base_w = layer.w.eval(ctx.vw, ctx.vh, ctx.unit, ctx.lh) * scale_x;
    let base_h = layer.h.eval(ctx.vw, ctx.vh, ctx.unit, ctx.lh) * scale_y;
    if base_w <= 0.0 || base_h <= 0.0 {
        return;
    }

    // Full-width centered layers (like the horizon line and curtains) stay flush to
    // [0, vw] even on odd GUI widths (e.g. 427 px at scale 3).
    let ax = if layer.w == Dim::w(100.0) && layer.x == Dim::ZERO && px_f == 0.5 {
        ctx.vw * 0.5
    } else {
        ax
    };
    let anchor_x = ax + ox + eff.dx;
    let anchor_y = ay + oy + eff.dy;
    let mut x0 = anchor_x - px_f * base_w;
    let mut x1 = x0 + base_w;
    let mut y0 = anchor_y - py_f * base_h;
    let mut y1 = y0 + base_h;

    let mut uv_clip = [0.0_f32, 0.0, 1.0, 1.0];
    if layer.bind.clip_x {
        let p = ctx.progress;
        let full_w = x1 - x0;
        let kept = full_w * p;
        let cut_left = px_f * (full_w - kept);
        let cut_right = (1.0 - px_f) * (full_w - kept);
        x0 += cut_left;
        x1 -= cut_right;
        uv_clip[0] = px_f * (1.0 - p);
        uv_clip[2] = 1.0 - (1.0 - px_f) * (1.0 - p);
    }
    if layer.bind.clip_y {
        let p = ctx.progress;
        let full_h = y1 - y0;
        let kept = full_h * p;
        let cut_top = py_f * (full_h - kept);
        let cut_bot = (1.0 - py_f) * (full_h - kept);
        y0 += cut_top;
        y1 -= cut_bot;
        uv_clip[1] = py_f * (1.0 - p);
        uv_clip[3] = 1.0 - (1.0 - py_f) * (1.0 - p);
    }
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let zx0 = ctx.cx + (x0 - ctx.cx) * eff.zoom;
    let zx1 = ctx.cx + (x1 - ctx.cx) * eff.zoom;
    let zy0 = ctx.cy + (y0 - ctx.cy) * eff.zoom;
    let zy1 = ctx.cy + (y1 - ctx.cy) * eff.zoom;

    let override_color = tracks
        .and_then(|t| t.color.as_ref())
        .and_then(|c| c.sample(ctx.phase_ms, ctx.style, ctx.logo, ctx.vw));

    match &layer.kind {
        LayerKind::Rect { color, border } => {
            let alpha_u8 = to_u8_alpha(eff.alpha, ctx.vanilla_alpha);
            if alpha_u8 == 0 {
                return;
            }
            let (fill_argb, is_brand) = if let Some(pair) = override_color {
                Some(pair)
            } else {
                color.and_then(|c| {
                    c.resolve(ctx.style, ctx.logo, ctx.vw)
                        .map(|argb| (argb, c.is_brand_mark()))
                })
            }
            .unzip();
            if let (Some(argb), Some(is_brand)) = (fill_argb, is_brand) {
                let rect = [zx0, zy0, zx1 - zx0, zy1 - zy0];
                if is_brand {
                    draw_styled_rect(batch, atlas, ctx.style, rect, argb, alpha_u8);
                } else {
                    batch.fill(
                        atlas,
                        rect[0],
                        rect[1],
                        rect[2],
                        rect[3],
                        faded(argb, alpha_u8),
                    );
                }
            }
            if let Some(border) = border
                && let Some(b_argb) = border.color.resolve(ctx.style, ctx.logo, ctx.vw)
            {
                let bw = border.width.eval(ctx.vw, ctx.vh, ctx.unit, ctx.lh) * eff.zoom;
                if bw > 0.0 {
                    let c = faded(b_argb, alpha_u8);
                    let w = zx1 - zx0;
                    let h = zy1 - zy0;
                    let inner_h = (h - 2.0 * bw).max(0.0);
                    batch.fill(atlas, zx0, zy0, w, bw, c);
                    batch.fill(atlas, zx0, zy1 - bw, w, bw, c);
                    if inner_h > 0.0 {
                        batch.fill(atlas, zx0, zy0 + bw, bw, inner_h, c);
                        batch.fill(atlas, zx1 - bw, zy0 + bw, bw, inner_h, c);
                    }
                }
            }
        }
        LayerKind::Sprite {
            sprite,
            tint,
            uv,
            frames,
        } => {
            let Some(base_rect) = lookup_sprite(atlas, sprite) else {
                return;
            };
            let alpha_u8 = to_u8_alpha(eff.alpha, false);
            if alpha_u8 == 0 {
                return;
            }
            let argb = override_color
                .map(|(c, _)| c)
                .or_else(|| tint.resolve(ctx.style, ctx.logo, ctx.vw))
                .unwrap_or(u32::MAX);
            let u0 = lerp(uv[0], uv[2], uv_clip[0]);
            let u1 = lerp(uv[0], uv[2], uv_clip[2]);
            let mut v_lo = uv[1];
            let mut v_hi = uv[3];
            if let Some(fb) = frames
                && fb.count > 1
            {
                let idx = if fb.bind_progress {
                    ((ctx.progress * fb.count as f32).floor() as u32).min(fb.count - 1)
                } else {
                    let ft = fb.frametime_ms.unwrap_or(50).max(1) as f32;
                    let step = (ctx.elapsed_total_ms / ft).floor() as u32;
                    if fb.loop_frames {
                        step % fb.count
                    } else {
                        step.min(fb.count - 1)
                    }
                };
                let span_v = (v_hi - v_lo) / fb.count as f32;
                v_lo += span_v * idx as f32;
                v_hi = v_lo + span_v;
            }
            let v0 = lerp(v_lo, v_hi, uv_clip[1]);
            let v1 = lerp(v_lo, v_hi, uv_clip[3]);
            let sub = Rect {
                u0: lerp(base_rect.u0, base_rect.u1, u0.clamp(0.0, 1.0)),
                u1: lerp(base_rect.u0, base_rect.u1, u1.clamp(0.0, 1.0)),
                v0: lerp(base_rect.v0, base_rect.v1, v0.clamp(0.0, 1.0)),
                v1: lerp(base_rect.v0, base_rect.v1, v1.clamp(0.0, 1.0)),
                w: base_rect.w,
                h: base_rect.h,
            };
            batch.rect_uv(zx0, zy0, zx1 - zx0, zy1 - zy0, sub, faded(argb, alpha_u8));
        }
        LayerKind::Group { .. } | LayerKind::LogoFills => unreachable!(),
    }
}

fn lookup_sprite(atlas: &HudAtlas, key: &SpriteKey) -> Option<Rect> {
    if let Some(r) = atlas.sprites.get(&key.primary) {
        return Some(*r);
    }
    if let Some(alt) = &key.alt
        && let Some(r) = atlas.sprites.get(alt)
    {
        return Some(*r);
    }
    if let Some(fb) = &key.fallback
        && let Some(r) = atlas.sprites.get(fb)
    {
        return Some(*r);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level_loading::{OverlayPhase, ReloadOverlay};
    use crate::reload_transition::{
        Anchor, BorderSpec, CONTEXT_RELOAD, CONTEXT_SHADER, ColorSource, FlipbookFrames, Pivot,
        PoolEntry, ProgressBind, SelectionMode, TransitionContext, TransitionPool, TransitionSpec,
    };
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn dim_parse_and_eval_supports_linear_combinations() {
        let d = Dim::parse("50h + 0.5u").unwrap();
        assert_eq!(d.eval(1280.0, 720.0, 30.0, 180.0), 375.0);

        let d = Dim::parse("4lh - 4px").unwrap();
        assert_eq!(d.eval(1280.0, 720.0, 30.0, 180.0), 716.0);

        assert_eq!(Dim::parse("-4u").unwrap().eval(0.0, 0.0, 10.0, 0.0), -40.0);
        assert_eq!(
            Dim::parse("100w").unwrap().eval(640.0, 0.0, 0.0, 0.0),
            640.0
        );
        assert_eq!(Dim::parse("6px").unwrap().eval(0.0, 0.0, 0.0, 0.0), 6.0);
        assert_eq!(Dim::parse("0").unwrap(), Dim::ZERO);
        assert!(Dim::parse("").is_none());
        assert!(Dim::parse("10em").is_none());
        assert!(Dim::parse("10u 5px").is_none());
    }

    #[test]
    fn transition_pool_selection_modes_and_context_filter() {
        let mk = |id: &str, weight: u32, contexts: u8| PoolEntry {
            id: id.into(),
            weight,
            contexts,
            spec: TransitionSpec {
                timing: TimingSpec {
                    enter_ms: weight * 10,
                    min_total_ms: 0,
                    wait_for_full_bar: false,
                    full_hold_ms: 0,
                    bar_clear_ms: 0,
                    exit_ms: 0,
                },
                scene: TransitionScene::static_vanilla(),
            },
        };
        let pool = TransitionPool {
            selection: SelectionMode::RandomNoRepeat,
            entries: vec![
                mk("a", 1, CONTEXT_RELOAD),
                mk("b", 2, CONTEXT_RELOAD | CONTEXT_SHADER),
                mk("c", 3, CONTEXT_RELOAD | CONTEXT_SHADER),
            ],
        };
        let mut last = None;
        let mut prev_ms = 0;
        for seed in 0..20u64 {
            let spec = pool
                .select(TransitionContext::Reload, &mut last, seed)
                .unwrap();
            if seed > 0 {
                assert_ne!(spec.timing.enter_ms, prev_ms, "must not repeat");
            }
            prev_ms = spec.timing.enter_ms;
        }

        // Shader context excludes "a" (enter_ms == 10).
        for seed in 0..10u64 {
            let spec = pool
                .select(TransitionContext::Shader, &mut last, seed)
                .unwrap();
            assert!(spec.timing.enter_ms == 20 || spec.timing.enter_ms == 30);
        }

        let seq_pool = TransitionPool {
            selection: SelectionMode::Sequential,
            entries: pool.entries.clone(),
        };
        let mut last_seq = None;
        let order: Vec<u32> = (0..4)
            .map(|_| {
                seq_pool
                    .select(TransitionContext::Reload, &mut last_seq, 0)
                    .unwrap()
                    .timing
                    .enter_ms
            })
            .collect();
        assert_eq!(order, vec![10, 20, 30, 10]);

        let first_pool = TransitionPool {
            selection: SelectionMode::First,
            entries: pool.entries,
        };
        let mut last_first = None;
        assert_eq!(
            first_pool
                .select(TransitionContext::Shader, &mut last_first, 99)
                .unwrap()
                .timing
                .enter_ms,
            20
        );
    }

    #[test]
    fn custom_bar_border_and_clip_x_progress_draw_expected_quads() {
        let size = [640u32, 360u32];
        let atlas = HudAtlas::boot();
        let style = LoadingOverlayStyle::new(0xFF10_1010);
        let scene = Arc::new(TransitionScene {
            layers: vec![
                Layer {
                    kind: LayerKind::Rect {
                        color: None,
                        border: Some(BorderSpec {
                            width: Dim::px(1.0),
                            color: ColorSource::BarBorder,
                        }),
                    },
                    anchor: Anchor::Bar,
                    pivot: Pivot::Center,
                    w: Dim::px(200.0),
                    h: Dim::px(10.0),
                    ..Default::default()
                },
                Layer {
                    kind: LayerKind::Rect {
                        color: Some(ColorSource::BarFill),
                        border: None,
                    },
                    anchor: Anchor::Bar,
                    pivot: Pivot::Left,
                    x: Dim::px(-98.0),
                    w: Dim::px(196.0),
                    h: Dim::px(6.0),
                    bind: ProgressBind {
                        clip_x: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ],
            bar: BarMode::Hidden,
            opaque_during_hold: false,
            block_input: false,
            vanilla_alpha_rounding: false,
        });
        let spec = TransitionSpec {
            timing: TimingSpec {
                enter_ms: 0,
                min_total_ms: 0,
                wait_for_full_bar: false,
                full_hold_ms: 0,
                bar_clear_ms: 0,
                exit_ms: 0,
            },
            scene,
        };
        let mut batch = HudBatch::scratch(size);
        draw_scene(
            &spec.scene,
            spec.timing,
            OverlayPhase::Hold,
            0.0,
            0.5,
            None,
            &mut batch,
            &atlas,
            &style,
            &[],
            "",
        );
        let quads = batch.vertices.as_chunks::<6>().0;
        // 4 border quads + 1 clipped fill quad (width 98.0).
        assert_eq!(quads.len(), 5);
        let fill = &quads[4];
        let x0 = fill.iter().map(|v| v.pos[0]).fold(f32::MAX, f32::min);
        let x1 = fill.iter().map(|v| v.pos[0]).fold(f32::MIN, f32::max);
        assert!(
            ((x1 - x0) - 98.0).abs() < 0.01,
            "expected width 98, got {}",
            x1 - x0
        );

        let mut overlay = ReloadOverlay::with_spec(spec);
        let now = Instant::now();
        let frame = overlay.frame(now, 0.5, 1.0);
        assert!(!frame.is_opaque(&style));
        assert!(!frame.blocks_input());
        assert!(!overlay.blocks_input());
        assert!(frame.bar_alpha.is_none());
        let _ = now + Duration::from_millis(1);
    }

    #[test]
    fn sprite_clip_x_and_flipbook_frames_crop_uvs_proportionally() {
        let size = [320u32, 240u32];
        let mut atlas = HudAtlas::boot();
        atlas.sprites.insert(
            "test:gui/bar".into(),
            Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 1.0,
                v1: 1.0,
                w: 100,
                h: 40,
            },
        );
        let style = LoadingOverlayStyle::new(0xFF00_0000);
        let scene = TransitionScene {
            layers: vec![Layer {
                kind: LayerKind::Sprite {
                    sprite: SpriteKey::new("test:gui/bar"),
                    tint: ColorSource::Literal(u32::MAX),
                    uv: [0.0, 0.0, 1.0, 1.0],
                    frames: Some(FlipbookFrames {
                        count: 4,
                        frametime_ms: None,
                        bind_progress: true,
                        loop_frames: false,
                    }),
                },
                anchor: Anchor::Center,
                pivot: Pivot::Left,
                w: Dim::px(100.0),
                h: Dim::px(10.0),
                bind: ProgressBind {
                    clip_x: true,
                    ..Default::default()
                },
                ..Default::default()
            }],
            bar: BarMode::Hidden,
            opaque_during_hold: false,
            block_input: false,
            vanilla_alpha_rounding: false,
        };
        let timing = TimingSpec {
            enter_ms: 0,
            min_total_ms: 0,
            wait_for_full_bar: false,
            full_hold_ms: 0,
            bar_clear_ms: 0,
            exit_ms: 0,
        };
        let mut batch = HudBatch::scratch(size);
        // Progress 0.5 -> frame index 2 (v: 0.5..0.75) and horizontal clip u: 0.0..0.5, w: 50.0.
        draw_scene(
            &scene,
            timing,
            OverlayPhase::Hold,
            0.0,
            0.5,
            None,
            &mut batch,
            &atlas,
            &style,
            &[],
            "",
        );
        let quads = batch.vertices.as_chunks::<6>().0;
        assert_eq!(quads.len(), 1);
        let q = &quads[0];
        let x0 = q.iter().map(|v| v.pos[0]).fold(f32::MAX, f32::min);
        let x1 = q.iter().map(|v| v.pos[0]).fold(f32::MIN, f32::max);
        let u0 = q.iter().map(|v| v.uv[0]).fold(f32::MAX, f32::min);
        let u1 = q.iter().map(|v| v.uv[0]).fold(f32::MIN, f32::max);
        let v0 = q.iter().map(|v| v.uv[1]).fold(f32::MAX, f32::min);
        let v1 = q.iter().map(|v| v.uv[1]).fold(f32::MIN, f32::max);
        assert!(((x1 - x0) - 50.0).abs() < 0.01);
        assert!((u0 - 0.0).abs() < 1e-4 && (u1 - 0.5).abs() < 1e-4);
        assert!((v0 - 0.5).abs() < 1e-4 && (v1 - 0.75).abs() < 1e-4);
    }
}
