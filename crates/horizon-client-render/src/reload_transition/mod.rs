//! Declarative, bounded 2D transition scenes for the reload overlay.
//! Vanilla's static fade, Horizon's built-in animated transitions, and resource
//! pack transitions (`assets/horizon/transitions.json`) all evaluate through
//! the same [`TransitionScene`] drawer with zero per-frame allocations.

mod draw;
use draw::mix_argb;
#[cfg(test)]
pub(crate) use draw::portal_z_clear;
pub(crate) use draw::{draw_scene, lerp, span};

use crate::level_loading::{BarSpec, LogoFill, OverlayPhase, TimingSpec};
use mod_api::LoadingOverlayStyle;
use std::sync::Arc;

pub const CONTEXT_RELOAD: u8 = 1;
pub const CONTEXT_SHADER: u8 = 2;
pub const CONTEXT_STARTUP: u8 = 4;

const STEM_FALLBACK: u32 = 0xFFEC_EDF3;
const REFLECTION_FALLBACK: u32 = 0x5CEC_EDF3;
const ACCENT_FALLBACK: u32 = 0xFF9A_86FF;

/// Safe, bounded easing curves shared by built-in and resource-pack transitions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Easing {
    #[default]
    Linear,
    InQuad,
    OutQuad,
    InOutQuad,
    OutCubic,
    InOutCubic,
}

impl Easing {
    pub fn apply(self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        match self {
            Self::Linear => x,
            Self::InQuad => x * x,
            Self::OutQuad => 1.0 - (1.0 - x) * (1.0 - x),
            Self::InOutQuad => {
                if x < 0.5 {
                    2.0 * x * x
                } else {
                    1.0 - (-2.0 * x + 2.0).powi(2) / 2.0
                }
            }
            Self::OutCubic => 1.0 - (1.0 - x).powi(3),
            Self::InOutCubic => {
                if x < 0.5 {
                    4.0 * x * x * x
                } else {
                    1.0 - (-2.0 * x + 2.0).powi(3) / 2.0
                }
            }
        }
    }
}

/// Resolution-independent length expressed as a linear combination of:
/// `u` (logo grid unit `floor(logoHeight / 6)`), `lh` (`logoHeight`),
/// `w` / `h` (viewport percentage, e.g. `100w` = full width, `50h` = half height),
/// and `px` (GUI pixels).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Dim {
    pub u: f32,
    pub lh: f32,
    pub w: f32,
    pub h: f32,
    pub px: f32,
}

impl Dim {
    pub const ZERO: Self = Self {
        u: 0.0,
        lh: 0.0,
        w: 0.0,
        h: 0.0,
        px: 0.0,
    };

    pub const fn u(v: f32) -> Self {
        Self { u: v, ..Self::ZERO }
    }

    pub const fn lh(v: f32) -> Self {
        Self {
            lh: v,
            ..Self::ZERO
        }
    }

    pub const fn w(pct: f32) -> Self {
        Self {
            w: pct,
            ..Self::ZERO
        }
    }

    pub const fn h(pct: f32) -> Self {
        Self {
            h: pct,
            ..Self::ZERO
        }
    }

    pub const fn px(v: f32) -> Self {
        Self {
            px: v,
            ..Self::ZERO
        }
    }

    pub fn eval(self, vw: f32, vh: f32, unit: f32, lh: f32) -> f32 {
        self.u * unit + self.lh * lh + self.w * 0.01 * vw + self.h * 0.01 * vh + self.px
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        Self {
            u: lerp(self.u, other.u, t),
            lh: lerp(self.lh, other.lh, t),
            w: lerp(self.w, other.w, t),
            h: lerp(self.h, other.h, t),
            px: lerp(self.px, other.px, t),
        }
    }

    /// Parse additive linear terms such as `"-4u"`, `"100w"`, `"50h + 0.5u"`,
    /// `"4lh - 4px"`, `"6px"`, or `"0"`.
    pub fn parse(input: &str) -> Option<Self> {
        let mut out = Self::ZERO;
        let mut rest = input.trim();
        if rest.is_empty() {
            return None;
        }
        let mut saw_term = false;
        while !rest.is_empty() {
            let mut sign = 1.0_f32;
            let mut saw_sign = false;
            loop {
                rest = rest.trim_start();
                if let Some(after) = rest.strip_prefix('+') {
                    saw_sign = true;
                    rest = after;
                } else if let Some(after) = rest.strip_prefix('-') {
                    saw_sign = true;
                    sign = -sign;
                    rest = after;
                } else {
                    break;
                }
            }
            if saw_term && !saw_sign {
                return None;
            }
            let num_end = rest
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(rest.len());
            if num_end == 0 {
                return None;
            }
            let num: f32 = rest[..num_end].parse().ok()?;
            if !num.is_finite() {
                return None;
            }
            let val = sign * num;
            rest = &rest[num_end..];
            let unit_end = rest
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(rest.len());
            let unit = &rest[..unit_end];
            rest = &rest[unit_end..];
            match unit {
                "" | "px" => out.px += val,
                "u" => out.u += val,
                "lh" => out.lh += val,
                "w" => out.w += val,
                "h" => out.h += val,
                _ => return None,
            }
            saw_term = true;
            rest = rest.trim_start();
        }
        saw_term.then_some(out)
    }
}

/// Anchor point on the viewport where a layer's `(x, y)` offset originates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    #[default]
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
    HorizonTop,
    HorizonBottom,
    Bar,
}

impl Anchor {
    fn resolve(self, vw: f32, vh: f32, line_top: f32, line_bottom: f32) -> (f32, f32) {
        let cx = ((vw as i32) / 2) as f32;
        let cy = ((vh as i32) / 2) as f32;
        let bar_y = (f64::from(vh) * 0.8325) as i32 as f32;
        match self {
            Self::TopLeft => (0.0, 0.0),
            Self::Top => (cx, 0.0),
            Self::TopRight => (vw, 0.0),
            Self::Left => (0.0, cy),
            Self::Center => (cx, cy),
            Self::Right => (vw, cy),
            Self::BottomLeft => (0.0, vh),
            Self::Bottom => (cx, vh),
            Self::BottomRight => (vw, vh),
            Self::HorizonTop => (cx, line_top),
            Self::HorizonBottom => (cx, line_bottom),
            Self::Bar => (cx, bar_y),
        }
    }
}

/// Point within a layer's box aligned to `(anchor + x + dx, anchor + y + dy)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pivot {
    TopLeft,
    Top,
    TopRight,
    Left,
    #[default]
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Pivot {
    fn factors(self) -> (f32, f32) {
        match self {
            Self::TopLeft => (0.0, 0.0),
            Self::Top => (0.5, 0.0),
            Self::TopRight => (1.0, 0.0),
            Self::Left => (0.0, 0.5),
            Self::Center => (0.5, 0.5),
            Self::Right => (1.0, 0.5),
            Self::BottomLeft => (0.0, 1.0),
            Self::Bottom => (0.5, 1.0),
            Self::BottomRight => (1.0, 1.0),
        }
    }
}

/// Semantic color token (automatically follows Monochrome Logo and mod style hooks)
/// or a literal ARGB value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSource {
    Background,
    Stem,
    Reflection,
    Accent,
    BarBackground,
    BarFill,
    BarBorder,
    Literal(u32),
}

impl ColorSource {
    fn is_brand_mark(self) -> bool {
        matches!(self, Self::Stem | Self::Reflection | Self::Accent)
    }

    fn resolve(self, style: &LoadingOverlayStyle, logo: &[LogoFill], vw: f32) -> Option<u32> {
        let find_logo = |pred: &dyn Fn(&LogoFill) -> bool, fallback: u32| {
            logo.iter().find(|f| pred(f)).map_or(fallback, |(_, c)| *c)
        };
        match self {
            Self::Background => Some(style.background),
            Self::Stem => Some(find_logo(
                &|f| f.0[2] < vw as i32 - 2 && f.1 >> 24 == 0xFF,
                STEM_FALLBACK,
            )),
            Self::Reflection => Some(find_logo(
                &|f| f.0[2] < vw as i32 - 2 && f.1 >> 24 < 0xFF,
                REFLECTION_FALLBACK,
            )),
            Self::Accent => Some(find_logo(&|f| f.0[2] >= vw as i32 - 2, ACCENT_FALLBACK)),
            Self::BarBackground => style.bar_background,
            Self::BarFill => Some(style.bar_fill),
            Self::BarBorder => Some(style.bar_border),
            Self::Literal(c) => Some(c),
        }
    }
}

/// Endpoint of a zoom track (`"clear"` resolves dynamically to clear the viewport).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoomTarget {
    Factor(f32),
    Clear,
}

impl ZoomTarget {
    fn resolve(self, z_clear: f32) -> f32 {
        match self {
            Self::Factor(v) => v.max(0.001),
            Self::Clear => z_clear,
        }
    }
}

/// Whether zoom interpolates linearly or exponentially (constant apparent speed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ZoomCurve {
    #[default]
    Linear,
    Exp,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keyframe<T> {
    pub ms: f32,
    pub value: T,
    pub ease: Easing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track<T>(pub Vec<Keyframe<T>>);

impl<T> Default for Track<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T: Copy> Track<T> {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn two(from: T, to: T, start_ms: f32, end_ms: f32, ease: Easing) -> Self {
        Self(vec![
            Keyframe {
                ms: start_ms,
                value: from,
                ease: Easing::Linear,
            },
            Keyframe {
                ms: end_ms,
                value: to,
                ease,
            },
        ])
    }

    pub fn shifted(&self, delay_ms: f32) -> Self {
        Self(
            self.0
                .iter()
                .map(|kf| Keyframe {
                    ms: kf.ms + delay_ms,
                    value: kf.value,
                    ease: kf.ease,
                })
                .collect(),
        )
    }

    fn sample_with(&self, ms: f32, interp: impl Fn(T, T, f32) -> T) -> Option<T> {
        let first = self.0.first()?;
        if ms <= first.ms {
            return Some(first.value);
        }
        for pair in self.0.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if ms <= b.ms {
                let u = span(ms, a.ms, b.ms);
                return Some(interp(a.value, b.value, b.ease.apply(u)));
            }
        }
        self.0.last().map(|k| k.value)
    }
}

impl Track<f32> {
    fn sample(&self, ms: f32) -> Option<f32> {
        self.sample_with(ms, lerp)
    }
}

impl Track<Dim> {
    fn sample(&self, ms: f32, vw: f32, vh: f32, unit: f32, lh: f32) -> Option<f32> {
        self.sample_with(ms, Dim::lerp)
            .map(|d| d.eval(vw, vh, unit, lh))
    }
}

impl Track<ZoomTarget> {
    fn sample(&self, ms: f32, z_clear: f32, curve: ZoomCurve) -> Option<f32> {
        self.sample_with(ms, |a, b, t| {
            let (va, vb) = (a.resolve(z_clear), b.resolve(z_clear));
            let v = match curve {
                ZoomCurve::Linear => lerp(va, vb, t),
                ZoomCurve::Exp => va * (vb / va).powf(t),
            };
            ZoomTarget::Factor(v)
        })
        .map(|z| z.resolve(z_clear))
    }
}

impl Track<ColorSource> {
    fn sample(
        &self,
        ms: f32,
        style: &LoadingOverlayStyle,
        logo: &[LogoFill],
        vw: f32,
    ) -> Option<(u32, bool)> {
        let first = self.0.first()?;
        if ms <= first.ms {
            return first
                .value
                .resolve(style, logo, vw)
                .map(|c| (c, first.value.is_brand_mark()));
        }
        for pair in self.0.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if ms <= b.ms {
                let ca = a.value.resolve(style, logo, vw)?;
                let cb = b.value.resolve(style, logo, vw)?;
                let t = b.ease.apply(span(ms, a.ms, b.ms));
                let mixed = mix_argb(ca, cb, t);
                return Some((mixed, a.value.is_brand_mark() && b.value.is_brand_mark()));
            }
        }
        let last = self.0.last()?;
        last.value
            .resolve(style, logo, vw)
            .map(|c| (c, last.value.is_brand_mark()))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ZoomTrack {
    pub track: Track<ZoomTarget>,
    pub curve: ZoomCurve,
}

impl ZoomTrack {
    pub fn shifted(&self, delay_ms: f32) -> Self {
        Self {
            track: self.track.shifted(delay_ms),
            curve: self.curve,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PhaseTracks {
    pub alpha: Option<Track<f32>>,
    pub dx: Option<Track<Dim>>,
    pub dy: Option<Track<Dim>>,
    pub scale_x: Option<Track<f32>>,
    pub scale_y: Option<Track<f32>>,
    pub zoom: Option<ZoomTrack>,
    pub color: Option<Track<ColorSource>>,
}

impl PhaseTracks {
    /// Merge `overlay` onto `self`, keeping any tracks not replaced by `overlay`.
    pub fn merge_shifted(&self, delay_ms: f32, overlay: &Self) -> Self {
        let pick = |base: &Option<Track<f32>>, over: &Option<Track<f32>>| {
            over.clone()
                .or_else(|| base.as_ref().map(|t| t.shifted(delay_ms)))
        };
        let pick_d = |base: &Option<Track<Dim>>, over: &Option<Track<Dim>>| {
            over.clone()
                .or_else(|| base.as_ref().map(|t| t.shifted(delay_ms)))
        };
        Self {
            alpha: pick(&self.alpha, &overlay.alpha),
            dx: pick_d(&self.dx, &overlay.dx),
            dy: pick_d(&self.dy, &overlay.dy),
            scale_x: pick(&self.scale_x, &overlay.scale_x),
            scale_y: pick(&self.scale_y, &overlay.scale_y),
            zoom: overlay
                .zoom
                .clone()
                .or_else(|| self.zoom.as_ref().map(|z| z.shifted(delay_ms))),
            color: overlay
                .color
                .clone()
                .or_else(|| self.color.as_ref().map(|t| t.shifted(delay_ms))),
        }
    }
}

/// Bindings that couple a layer's geometry or opacity directly to live reload progress.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProgressBind {
    pub scale_x: bool,
    pub scale_y: bool,
    pub clip_x: bool,
    pub clip_y: bool,
    pub alpha: bool,
}

/// Bitmask of lifecycle phases in which a layer is visible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhaseMask(pub u8);

impl PhaseMask {
    pub const ENTER: u8 = 1;
    pub const HOLD: u8 = 2;
    pub const BAR_CLEAR: u8 = 4;
    pub const EXIT: u8 = 8;
    pub const ALL: Self = Self(Self::ENTER | Self::HOLD | Self::BAR_CLEAR | Self::EXIT);

    pub const fn contains(self, phase: OverlayPhase) -> bool {
        let bit = match phase {
            OverlayPhase::Enter { .. } => Self::ENTER,
            OverlayPhase::Hold => Self::HOLD,
            OverlayPhase::BarClear { .. } => Self::BAR_CLEAR,
            OverlayPhase::Exit { .. } => Self::EXIT,
        };
        (self.0 & bit) != 0
    }
}

impl Default for PhaseMask {
    fn default() -> Self {
        Self::ALL
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BorderSpec {
    pub width: Dim,
    pub color: ColorSource,
}

/// Vertical sprite-sheet animation metadata (`count` stacked equal-height frames).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlipbookFrames {
    pub count: u32,
    pub frametime_ms: Option<u32>,
    pub bind_progress: bool,
    pub loop_frames: bool,
}

/// Pre-normalized atlas lookup keys for a sprite layer (zero allocation per draw frame).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpriteKey {
    pub primary: String,
    pub alt: Option<String>,
    pub fallback: Option<String>,
}

impl SpriteKey {
    pub fn new(raw: impl Into<String>) -> Self {
        let primary = raw.into();
        let stripped = primary.strip_prefix("minecraft:");
        let alt = stripped.map(str::to_owned);
        let base = stripped.unwrap_or(&primary);
        let fallback = (!base.starts_with("gui/sprites/")).then(|| format!("gui/sprites/{base}"));
        Self {
            primary,
            alt,
            fallback,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayerKind {
    /// Engine-provided logo fills (used by `static_vanilla` so stock/parity logo tests stay exact).
    LogoFills,
    Rect {
        color: Option<ColorSource>,
        border: Option<BorderSpec>,
    },
    Sprite {
        sprite: SpriteKey,
        tint: ColorSource,
        uv: [f32; 4],
        frames: Option<FlipbookFrames>,
    },
    Group {
        children: Vec<Layer>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub kind: LayerKind,
    pub anchor: Anchor,
    pub pivot: Pivot,
    pub x: Dim,
    pub y: Dim,
    pub w: Dim,
    pub h: Dim,
    pub alpha: f32,
    pub phases: PhaseMask,
    pub bind: ProgressBind,
    pub enter: Option<PhaseTracks>,
    pub hold: Option<PhaseTracks>,
    pub bar_clear: Option<PhaseTracks>,
    pub exit: Option<PhaseTracks>,
}

impl Default for Layer {
    fn default() -> Self {
        Self {
            kind: LayerKind::Group {
                children: Vec::new(),
            },
            anchor: Anchor::Center,
            pivot: Pivot::Center,
            x: Dim::ZERO,
            y: Dim::ZERO,
            w: Dim::ZERO,
            h: Dim::ZERO,
            alpha: 1.0,
            phases: PhaseMask::ALL,
            bind: ProgressBind::default(),
            enter: None,
            hold: None,
            bar_clear: None,
            exit: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BarMode {
    Default(BarSpec),
    Hidden,
}

/// Complete declarative scene describing a reload transition.
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionScene {
    pub layers: Vec<Layer>,
    pub bar: BarMode,
    pub opaque_during_hold: bool,
    pub block_input: bool,
    /// Vanilla 26.4.1 backdrop rounding uses `ceil(t.max(0.15) * 255)` on enter and
    /// `ceil((1 - t) * 255)` on exit, with truncating mark alpha on enter/exit.
    pub vanilla_alpha_rounding: bool,
}

impl TransitionScene {
    pub fn static_vanilla() -> Arc<Self> {
        let bg = Layer {
            kind: LayerKind::Rect {
                color: Some(ColorSource::Background),
                border: None,
            },
            anchor: Anchor::TopLeft,
            pivot: Pivot::TopLeft,
            w: Dim::w(100.0),
            h: Dim::h(100.0),
            enter: Some(PhaseTracks {
                alpha: Some(Track::two(0.15, 1.0, 0.0, 500.0, Easing::Linear)),
                ..Default::default()
            }),
            exit: Some(PhaseTracks {
                alpha: Some(Track::two(1.0, 0.0, 0.0, 1000.0, Easing::Linear)),
                ..Default::default()
            }),
            ..Default::default()
        };
        let logo = Layer {
            kind: LayerKind::LogoFills,
            enter: Some(PhaseTracks {
                alpha: Some(Track::two(0.0, 1.0, 0.0, 500.0, Easing::Linear)),
                ..Default::default()
            }),
            exit: Some(PhaseTracks {
                alpha: Some(Track::two(1.0, 0.0, 0.0, 1000.0, Easing::Linear)),
                ..Default::default()
            }),
            ..Default::default()
        };
        Arc::new(Self {
            layers: vec![bg, logo],
            bar: BarMode::Default(BarSpec {
                enter_start_ms: 0.0,
                enter_end_ms: 0.0,
                enter_ease: Easing::Linear,
                clear_ease: Easing::Linear,
            }),
            opaque_during_hold: true,
            block_input: true,
            vanilla_alpha_rounding: true,
        })
    }

    pub fn portal_passthrough() -> Arc<Self> {
        let top_curtain = Layer {
            kind: LayerKind::Rect {
                color: Some(ColorSource::Background),
                border: None,
            },
            anchor: Anchor::HorizonTop,
            pivot: Pivot::Bottom,
            w: Dim::w(100.0),
            h: Dim::h(100.0),
            enter: Some(PhaseTracks {
                alpha: Some(Track::two(0.0, 1.0, 0.0, 350.0, Easing::OutCubic)),
                ..Default::default()
            }),
            ..Default::default()
        };
        let bottom_curtain = Layer {
            kind: LayerKind::Rect {
                color: Some(ColorSource::Background),
                border: None,
            },
            anchor: Anchor::HorizonBottom,
            pivot: Pivot::Top,
            w: Dim::w(100.0),
            h: Dim::h(100.0),
            enter: Some(PhaseTracks {
                alpha: Some(Track::two(0.0, 1.0, 0.0, 350.0, Easing::OutCubic)),
                ..Default::default()
            }),
            ..Default::default()
        };
        // Covers the horizon slit during Enter/Hold/BarClear so the background is solid;
        // omitted during Exit so the dissolving horizon line opens directly onto the world.
        let slit_fill = Layer {
            kind: LayerKind::Rect {
                color: Some(ColorSource::Background),
                border: None,
            },
            anchor: Anchor::HorizonTop,
            pivot: Pivot::Top,
            w: Dim::w(100.0),
            h: Dim::u(1.0),
            phases: PhaseMask(PhaseMask::ENTER | PhaseMask::HOLD | PhaseMask::BAR_CLEAR),
            enter: Some(PhaseTracks {
                alpha: Some(Track::two(0.0, 1.0, 0.0, 350.0, Easing::OutCubic)),
                ..Default::default()
            }),
            ..Default::default()
        };
        let pillar = |anchor, pivot, x, color| Layer {
            kind: LayerKind::Rect {
                color: Some(color),
                border: None,
            },
            anchor,
            pivot,
            x: Dim::u(x),
            w: Dim::u(2.0),
            h: Dim::u(4.0),
            enter: Some(PhaseTracks {
                alpha: Some(Track::two(0.0, 1.0, 0.0, 350.0, Easing::OutCubic)),
                ..Default::default()
            }),
            ..Default::default()
        };
        let horizon_line = Layer {
            kind: LayerKind::Rect {
                color: Some(ColorSource::Accent),
                border: None,
            },
            anchor: Anchor::HorizonTop,
            pivot: Pivot::Top,
            w: Dim::w(100.0),
            h: Dim::u(1.0),
            enter: Some(PhaseTracks {
                alpha: Some(Track::two(0.0, 1.0, 0.0, 350.0, Easing::OutCubic)),
                ..Default::default()
            }),
            exit: Some(PhaseTracks {
                alpha: Some(Track::two(1.0, 0.0, 0.0, 350.0, Easing::InOutQuad)),
                ..Default::default()
            }),
            ..Default::default()
        };
        let plane = Layer {
            kind: LayerKind::Group {
                children: vec![
                    top_curtain,
                    bottom_curtain,
                    slit_fill,
                    pillar(
                        Anchor::HorizonTop,
                        Pivot::BottomLeft,
                        -4.0,
                        ColorSource::Stem,
                    ),
                    pillar(
                        Anchor::HorizonTop,
                        Pivot::BottomLeft,
                        2.0,
                        ColorSource::Stem,
                    ),
                    pillar(
                        Anchor::HorizonBottom,
                        Pivot::TopLeft,
                        -4.0,
                        ColorSource::Reflection,
                    ),
                    pillar(
                        Anchor::HorizonBottom,
                        Pivot::TopLeft,
                        2.0,
                        ColorSource::Reflection,
                    ),
                    horizon_line,
                ],
            },
            exit: Some(PhaseTracks {
                zoom: Some(ZoomTrack {
                    track: Track::two(
                        ZoomTarget::Factor(1.0),
                        ZoomTarget::Clear,
                        150.0,
                        1000.0,
                        Easing::InOutQuad,
                    ),
                    curve: ZoomCurve::Exp,
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        Arc::new(Self {
            layers: vec![plane],
            bar: BarMode::Default(BarSpec {
                enter_start_ms: 0.0,
                enter_end_ms: 350.0,
                enter_ease: Easing::OutCubic,
                clear_ease: Easing::OutCubic,
            }),
            opaque_during_hold: true,
            block_input: true,
            vanilla_alpha_rounding: false,
        })
    }
}

/// How [`TransitionPool::select`] chooses among matching entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionMode {
    Random,
    #[default]
    RandomNoRepeat,
    Sequential,
    First,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionContext {
    Reload,
    Shader,
    Startup,
}

impl TransitionContext {
    pub const fn bit(self) -> u8 {
        match self {
            Self::Reload => CONTEXT_RELOAD,
            Self::Shader => CONTEXT_SHADER,
            Self::Startup => CONTEXT_STARTUP,
        }
    }
}

/// Declarative, bounded specification driving [`crate::level_loading::ReloadOverlay`].
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionSpec {
    pub timing: TimingSpec,
    pub scene: Arc<TransitionScene>,
}

impl TransitionSpec {
    /// Vanilla 26.4.1 `LoadingOverlay`: 500 ms linear enter with 15% backdrop floor,
    /// 1000 ms min hold, 1000 ms linear bar clear, 1000 ms linear exit.
    pub fn static_vanilla() -> Self {
        Self {
            timing: TimingSpec {
                enter_ms: 500,
                min_total_ms: 1000,
                wait_for_full_bar: false,
                full_hold_ms: 0,
                bar_clear_ms: 1000,
                exit_ms: 1000,
            },
            scene: TransitionScene::static_vanilla(),
        }
    }

    /// Portal passthrough: unified full-screen fade-in, bar settle, and exit where
    /// the horizon line fades directly to see-through over the live world while
    /// curtains and pillars zoom outward locked together.
    pub fn portal_passthrough() -> Self {
        Self {
            timing: TimingSpec {
                enter_ms: 350,
                min_total_ms: 680,
                wait_for_full_bar: true,
                full_hold_ms: 120,
                bar_clear_ms: 500,
                exit_ms: 1000,
            },
            scene: TransitionScene::portal_passthrough(),
        }
    }

    /// Horizon's built-in default animated transition when `reloadAnimation` is enabled.
    pub fn default_animated() -> Self {
        Self::portal_passthrough()
    }

    /// Variant tuned for standalone shader-pack compiles so fast toggles never stall
    /// on the resource-pack minimum hold floor.
    pub fn for_shader_compile(mut self) -> Self {
        self.timing.min_total_ms = self.timing.min_total_ms.min(self.timing.enter_ms);
        self.timing.full_hold_ms = 0;
        self.timing.wait_for_full_bar = false;
        self.timing.bar_clear_ms = self.timing.bar_clear_ms.min(350);
        self
    }

    /// Clamp timing into safe bounds.
    pub fn validated(mut self) -> Self {
        self.timing = self.timing.validated();
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PoolEntry {
    pub id: String,
    pub weight: u32,
    pub contexts: u8,
    pub spec: TransitionSpec,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TransitionPool {
    pub selection: SelectionMode,
    pub entries: Vec<PoolEntry>,
}

impl TransitionPool {
    pub fn select(
        &self,
        context: TransitionContext,
        last_index: &mut Option<usize>,
        seed: u64,
    ) -> Option<TransitionSpec> {
        let bit = context.bit();
        let candidates: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.weight > 0 && (e.contexts & bit) != 0)
            .map(|(i, _)| i)
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let chosen = match self.selection {
            SelectionMode::First => candidates[0],
            SelectionMode::Sequential => {
                let next_pos = last_index
                    .and_then(|prev| candidates.iter().position(|&i| i == prev))
                    .map_or(0, |pos| (pos + 1) % candidates.len());
                candidates[next_pos]
            }
            SelectionMode::Random => weighted_pick(&candidates, &self.entries, seed),
            SelectionMode::RandomNoRepeat => {
                if candidates.len() == 1 {
                    candidates[0]
                } else {
                    let filtered: Vec<usize> = candidates
                        .iter()
                        .copied()
                        .filter(|&i| Some(i) != *last_index)
                        .collect();
                    let pool = if filtered.is_empty() {
                        &candidates
                    } else {
                        &filtered
                    };
                    weighted_pick(pool, &self.entries, seed)
                }
            }
        };
        *last_index = Some(chosen);
        Some(self.entries[chosen].spec.clone())
    }
}

fn weighted_pick(candidates: &[usize], entries: &[PoolEntry], seed: u64) -> usize {
    let total: u64 = candidates
        .iter()
        .map(|&i| u64::from(entries[i].weight))
        .sum();
    if total == 0 {
        return candidates[0];
    }
    let mut pick = mix_seed(seed) % total;
    for &idx in candidates {
        let w = u64::from(entries[idx].weight);
        if pick < w {
            return idx;
        }
        pick -= w;
    }
    *candidates.last().unwrap()
}

/// Pick the next transition spec using a time- and sequence-mixed seed, falling
/// back to Horizon's default animated transition when no matching pack entry exists.
pub fn select_next(
    pool: Option<&TransitionPool>,
    context: TransitionContext,
    last_index: &mut Option<usize>,
    seq: &mut u64,
) -> TransitionSpec {
    *seq = seq.wrapping_add(1);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let seed = nanos ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    pool.and_then(|p| p.select(context, last_index, seed))
        .unwrap_or_else(TransitionSpec::default_animated)
}

fn mix_seed(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}
