//! Resource-pack reload transition parser (`assets/horizon/transitions.json` and
//! `assets/<namespace>/transitions/<name>.json`).

use horizon_client_render::{
    level_loading::{BarSpec, TimingSpec},
    reload_transition::{
        Anchor, BarMode, BorderSpec, CONTEXT_RELOAD, CONTEXT_SHADER, CONTEXT_STARTUP, ColorSource,
        Dim, Easing, FlipbookFrames, Keyframe, Layer, LayerKind, PhaseMask, PhaseTracks, Pivot,
        PoolEntry, ProgressBind, SelectionMode, SpriteKey, Track, TransitionPool, TransitionScene,
        TransitionSpec, ZoomCurve, ZoomTarget, ZoomTrack,
    },
    resource_source::{ResourceSource, read_resource_stack, stays_inside},
};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

const POOL_PATH: &str = "assets/horizon/transitions.json";
const MAX_JSON_BYTES: u64 = 256 * 1024;
const MAX_POOL_ENTRIES: usize = 32;
const MAX_LAYERS: usize = 64;
const MAX_DEPTH: usize = 8;
const MAX_KEYFRAMES: usize = 16;
const MAX_WEIGHT: u32 = 1000;

/// Load and merge `assets/horizon/transitions.json` across the active pack stack.
pub(super) fn load(root: &ResourceSource) -> Option<Arc<TransitionPool>> {
    let stack = read_resource_stack(&[root], POOL_PATH, MAX_JSON_BYTES);
    if stack.is_empty() {
        return None;
    }

    let mut selection = SelectionMode::RandomNoRepeat;
    let mut raw_entries: Vec<(String, u32, u8)> = Vec::new();

    for bytes in stack {
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            log::warn!("horizon: ignoring invalid JSON in {POOL_PATH}");
            continue;
        };
        let Some(obj) = doc.as_object() else {
            log::warn!("horizon: ignoring non-object {POOL_PATH}");
            continue;
        };
        if let Some(v) = obj.get("replace")
            && !v.is_boolean()
        {
            log::warn!("horizon: ignoring {POOL_PATH} with non-boolean 'replace'");
            continue;
        }
        if let Some(v) = obj.get("entries")
            && !v.is_array()
        {
            log::warn!("horizon: ignoring {POOL_PATH} with non-array 'entries'");
            continue;
        }
        if obj.get("replace").and_then(Value::as_bool).unwrap_or(false) {
            raw_entries.clear();
        }
        if let Some(sel_str) = obj.get("selection").and_then(Value::as_str) {
            if let Some(mode) = parse_selection(sel_str) {
                selection = mode;
            } else {
                log::warn!("horizon: unknown transition selection mode {sel_str:?}");
            }
        }
        if let Some(list) = obj.get("entries").and_then(Value::as_array) {
            for item in list {
                let Some(entry_obj) = item.as_object() else {
                    continue;
                };
                let Some(raw_id) = entry_obj.get("id").and_then(Value::as_str) else {
                    log::warn!("horizon: transition entry missing string 'id'");
                    continue;
                };
                let weight = match entry_obj.get("weight") {
                    None => 1,
                    Some(v) => match v.as_u64() {
                        Some(0) => continue,
                        Some(w) => w.min(u64::from(MAX_WEIGHT)) as u32,
                        None => {
                            log::warn!(
                                "horizon: skipping transition entry {raw_id:?} with invalid weight {v}"
                            );
                            continue;
                        }
                    },
                };
                let contexts = parse_contexts(entry_obj.get("contexts"));
                if contexts == 0 {
                    continue;
                }
                raw_entries.push((raw_id.to_owned(), weight, contexts));
            }
        }
    }

    if raw_entries.len() > MAX_POOL_ENTRIES {
        let start = raw_entries.len() - MAX_POOL_ENTRIES;
        raw_entries.drain(0..start);
    }

    let mut entries = Vec::with_capacity(raw_entries.len());
    for (raw_id, weight, contexts) in raw_entries {
        let Some((ns, name)) = split_id(&raw_id) else {
            log::warn!("horizon: skipping invalid transition id {raw_id:?}");
            continue;
        };
        let path = format!("assets/{ns}/transitions/{name}.json");
        if !stays_inside(&path) {
            log::warn!("horizon: skipping unsafe transition path {path:?}");
            continue;
        }
        let Ok(bytes) = root.read_limited(&path, MAX_JSON_BYTES) else {
            log::warn!("horizon: missing transition definition {path}");
            continue;
        };
        match parse_transition_bytes(&bytes) {
            Ok(spec) => entries.push(PoolEntry {
                id: format!("{ns}:{name}"),
                weight,
                contexts,
                spec,
            }),
            Err(err) => {
                log::warn!("horizon: skipping invalid transition {path}: {err}");
            }
        }
    }

    if entries.is_empty() {
        return None;
    }
    Some(Arc::new(TransitionPool { selection, entries }))
}

/// Parse a single transition JSON file (also used by unit tests).
pub(super) fn parse_transition_bytes(bytes: &[u8]) -> Result<TransitionSpec, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|e| format!("invalid JSON: {e}"))?;
    parse_transition_value(&value)
}

pub(super) fn parse_transition_value(value: &Value) -> Result<TransitionSpec, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "transition root must be a JSON object".to_owned())?;

    let timing = parse_timing(obj.get("timing"));
    let opaque_during_hold = obj
        .get("opaque_during_hold")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let block_input = obj
        .get("block_input")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let bar = parse_bar(obj.get("bar"))?;

    let mut clips = BTreeMap::new();
    if let Some(clip_map) = obj.get("clips").and_then(Value::as_object) {
        for (name, clip_val) in clip_map {
            let parsed = parse_phase_tracks(clip_val, None)?;
            clips.insert(name.clone(), parsed);
        }
    }

    let mut layer_count = 0usize;
    let layers = match obj.get("layers") {
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(parse_layer(item, &clips, 0, &mut layer_count)?);
            }
            out
        }
        None => Vec::new(),
        Some(_) => return Err("'layers' must be an array".to_owned()),
    };

    let scene = Arc::new(TransitionScene {
        layers,
        bar,
        opaque_during_hold,
        block_input,
        vanilla_alpha_rounding: false,
    });
    Ok(TransitionSpec {
        timing: timing.validated(),
        scene,
    })
}

fn split_id(raw: &str) -> Option<(&str, &str)> {
    let (ns, name) = match raw.split_once(':') {
        Some((ns, name)) => (ns, name),
        None => ("horizon", raw),
    };
    if ns.is_empty() || name.is_empty() || !valid_ns(ns) || !valid_path(name) {
        return None;
    }
    Some((ns, name))
}

fn valid_ns(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.'))
}

fn valid_path(s: &str) -> bool {
    s.split('/').all(|seg| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && seg.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
            })
    })
}

fn parse_selection(s: &str) -> Option<SelectionMode> {
    match s {
        "random" => Some(SelectionMode::Random),
        "random_no_repeat" => Some(SelectionMode::RandomNoRepeat),
        "sequential" => Some(SelectionMode::Sequential),
        "first" => Some(SelectionMode::First),
        _ => None,
    }
}

fn parse_contexts(value: Option<&Value>) -> u8 {
    let Some(arr) = value.and_then(Value::as_array) else {
        return CONTEXT_RELOAD | CONTEXT_SHADER | CONTEXT_STARTUP;
    };
    let mut mask = 0u8;
    for item in arr {
        match item.as_str() {
            Some("reload") => mask |= CONTEXT_RELOAD,
            Some("shader") => mask |= CONTEXT_SHADER,
            Some("startup") => mask |= CONTEXT_STARTUP,
            _ => log::warn!("horizon: unknown transition context {item}"),
        }
    }
    mask
}

fn parse_timing(value: Option<&Value>) -> TimingSpec {
    let mut t = TimingSpec {
        enter_ms: 350,
        min_total_ms: 530,
        wait_for_full_bar: true,
        full_hold_ms: 120,
        bar_clear_ms: 500,
        exit_ms: 1000,
    };
    let Some(obj) = value.and_then(Value::as_object) else {
        return t;
    };
    let u32_field = |k: &str| {
        obj.get(k)
            .and_then(Value::as_u64)
            .map(|v| v.min(u64::from(u32::MAX)) as u32)
    };
    if let Some(v) = u32_field("enter_ms") {
        t.enter_ms = v;
    }
    if let Some(v) = u32_field("min_total_ms") {
        t.min_total_ms = v;
    } else if let Some(dwell) = u32_field("min_dwell_ms") {
        t.min_total_ms = t.enter_ms.saturating_add(dwell);
    }
    if let Some(v) = obj.get("wait_for_full_bar").and_then(Value::as_bool) {
        t.wait_for_full_bar = v;
    }
    if let Some(v) = u32_field("full_hold_ms") {
        t.full_hold_ms = v;
    }
    if let Some(v) = u32_field("bar_clear_ms") {
        t.bar_clear_ms = v;
    }
    if let Some(v) = u32_field("exit_ms") {
        t.exit_ms = v;
    }
    t
}

fn parse_bar(value: Option<&Value>) -> Result<BarMode, String> {
    let default_bar = BarSpec {
        enter_start_ms: 0.0,
        enter_end_ms: 350.0,
        enter_ease: Easing::OutCubic,
        clear_ease: Easing::OutCubic,
    };
    let Some(v) = value else {
        return Ok(BarMode::Default(default_bar));
    };
    if let Some(b) = v.as_bool() {
        return Ok(if b {
            BarMode::Default(default_bar)
        } else {
            BarMode::Hidden
        });
    }
    let obj = v
        .as_object()
        .ok_or_else(|| "'bar' must be a boolean or object".to_owned())?;
    let mut bar = default_bar;
    if let Some(enter) = obj.get("enter").and_then(Value::as_array)
        && enter.len() >= 2
    {
        bar.enter_start_ms = as_f32(&enter[0]).unwrap_or(0.0).max(0.0);
        bar.enter_end_ms = as_f32(&enter[1])
            .unwrap_or(bar.enter_start_ms)
            .max(bar.enter_start_ms);
        if let Some(e) = enter.get(2).and_then(Value::as_str) {
            bar.enter_ease = parse_easing(e)?;
        }
    }
    if let Some(clear) = obj.get("clear_ease").and_then(Value::as_str) {
        bar.clear_ease = parse_easing(clear)?;
    }
    Ok(BarMode::Default(bar))
}

fn parse_layer(
    value: &Value,
    clips: &BTreeMap<String, PhaseTracks>,
    depth: usize,
    layer_count: &mut usize,
) -> Result<Layer, String> {
    if depth > MAX_DEPTH {
        return Err(format!("layer nesting exceeds max depth {MAX_DEPTH}"));
    }
    *layer_count += 1;
    if *layer_count > MAX_LAYERS {
        return Err(format!("transition exceeds max layer count {MAX_LAYERS}"));
    }
    let obj = value
        .as_object()
        .ok_or_else(|| "layer must be a JSON object".to_owned())?;

    let kind = match obj.get("type").and_then(Value::as_str) {
        Some("rect") => {
            let color = match obj.get("color") {
                Some(v) if !v.is_null() => Some(parse_color(v)?),
                _ => None,
            };
            let border = match obj.get("border") {
                Some(bv) if !bv.is_null() => {
                    let bobj = bv
                        .as_object()
                        .ok_or_else(|| "'border' must be an object".to_owned())?;
                    let width = match bobj.get("width") {
                        Some(w) => parse_dim(w)?,
                        None => Dim::px(1.0),
                    };
                    let bcolor = match bobj.get("color") {
                        Some(c) => parse_color(c)?,
                        None => ColorSource::BarBorder,
                    };
                    Some(BorderSpec {
                        width,
                        color: bcolor,
                    })
                }
                _ => None,
            };
            LayerKind::Rect { color, border }
        }
        Some("sprite") => {
            let sprite = obj
                .get("sprite")
                .and_then(Value::as_str)
                .ok_or_else(|| "sprite layer missing string 'sprite'".to_owned())?
                .to_owned();
            let tint = match obj.get("tint") {
                Some(v) if !v.is_null() => parse_color(v)?,
                _ => ColorSource::Literal(u32::MAX),
            };
            let uv = match obj.get("uv").and_then(Value::as_array) {
                Some(arr) if arr.len() == 4 => [
                    as_f32(&arr[0]).unwrap_or(0.0).clamp(0.0, 1.0),
                    as_f32(&arr[1]).unwrap_or(0.0).clamp(0.0, 1.0),
                    as_f32(&arr[2]).unwrap_or(1.0).clamp(0.0, 1.0),
                    as_f32(&arr[3]).unwrap_or(1.0).clamp(0.0, 1.0),
                ],
                None => [0.0, 0.0, 1.0, 1.0],
                Some(_) => return Err("'uv' must be a 4-element array [u0, v0, u1, v1]".to_owned()),
            };
            let frames = match obj.get("frames") {
                Some(fv) if !fv.is_null() => Some(parse_flipbook(fv)?),
                _ => None,
            };
            LayerKind::Sprite {
                sprite: SpriteKey::new(sprite),
                tint,
                uv,
                frames,
            }
        }
        Some("group") => {
            let mut children = Vec::new();
            if let Some(arr) = obj.get("children").and_then(Value::as_array) {
                children.reserve(arr.len());
                for child in arr {
                    children.push(parse_layer(child, clips, depth + 1, layer_count)?);
                }
            }
            LayerKind::Group { children }
        }
        Some("logo_fills") => LayerKind::LogoFills,
        other => return Err(format!("unknown layer type {other:?}")),
    };

    let anchor = match obj.get("anchor").and_then(Value::as_str) {
        Some(s) => parse_anchor(s)?,
        None => Anchor::Center,
    };
    let pivot = match obj.get("pivot").and_then(Value::as_str) {
        Some(s) => parse_pivot(s)?,
        None => Pivot::Center,
    };
    let dim = |k: &str| {
        obj.get(k)
            .map(parse_dim)
            .transpose()
            .map(Option::unwrap_or_default)
    };
    let x = dim("x")?;
    let y = dim("y")?;
    let w = dim("w")?;
    let h = dim("h")?;
    let alpha = obj
        .get("alpha")
        .and_then(as_f32)
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    let phases = parse_phase_mask(obj.get("phases"))?;
    let bind = parse_progress_bind(obj.get("bind"))?;

    let phase = |k: &str| {
        obj.get(k)
            .map(|v| parse_phase_tracks(v, Some(clips)))
            .transpose()
    };
    let enter = phase("enter")?;
    let hold = phase("hold")?;
    let bar_clear = phase("bar_clear")?;
    let exit = phase("exit")?;

    Ok(Layer {
        kind,
        anchor,
        pivot,
        x,
        y,
        w,
        h,
        alpha,
        phases,
        bind,
        enter,
        hold,
        bar_clear,
        exit,
    })
}

fn parse_flipbook(value: &Value) -> Result<FlipbookFrames, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "'frames' must be an object".to_owned())?;
    let count = obj
        .get("count")
        .and_then(Value::as_u64)
        .filter(|&c| c > 0)
        .ok_or_else(|| "'frames.count' must be a positive integer".to_owned())?
        .min(256) as u32;
    let bind_progress = obj.get("bind").and_then(Value::as_str) == Some("progress");
    let frametime_ms = obj
        .get("frametime_ms")
        .and_then(Value::as_u64)
        .map(|v| v.clamp(1, 60_000) as u32);
    let loop_frames = obj.get("loop").and_then(Value::as_bool).unwrap_or(true);
    Ok(FlipbookFrames {
        count,
        frametime_ms,
        bind_progress,
        loop_frames,
    })
}

fn parse_phase_mask(value: Option<&Value>) -> Result<PhaseMask, String> {
    let Some(v) = value else {
        return Ok(PhaseMask::ALL);
    };
    let arr = v
        .as_array()
        .ok_or_else(|| "'phases' must be an array".to_owned())?;
    let mut mask = 0u8;
    for item in arr {
        match item.as_str() {
            Some("enter") => mask |= PhaseMask::ENTER,
            Some("hold") => mask |= PhaseMask::HOLD,
            Some("bar_clear") => mask |= PhaseMask::BAR_CLEAR,
            Some("exit") => mask |= PhaseMask::EXIT,
            other => return Err(format!("unknown phase name {other:?}")),
        }
    }
    Ok(PhaseMask(mask))
}

fn parse_progress_bind(value: Option<&Value>) -> Result<ProgressBind, String> {
    let Some(v) = value else {
        return Ok(ProgressBind::default());
    };
    let obj = v
        .as_object()
        .ok_or_else(|| "'bind' must be an object".to_owned())?;
    let is_progress = |k: &str| obj.get(k).and_then(Value::as_str) == Some("progress");
    Ok(ProgressBind {
        scale_x: is_progress("scale_x"),
        scale_y: is_progress("scale_y"),
        clip_x: is_progress("clip_x"),
        clip_y: is_progress("clip_y"),
        alpha: is_progress("alpha"),
    })
}

fn opt_track<T: Copy>(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    parse_val: impl Fn(&Value) -> Result<T, String>,
) -> Result<Option<Track<T>>, String> {
    obj.get(key).map(|v| parse_track(v, parse_val)).transpose()
}

fn parse_phase_tracks(
    value: &Value,
    clips: Option<&BTreeMap<String, PhaseTracks>>,
) -> Result<PhaseTracks, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "phase track block must be an object".to_owned())?;
    let f32_val = |v: &Value| as_f32(v).ok_or_else(|| format!("expected number, got {v}"));
    let overlay = PhaseTracks {
        alpha: opt_track(obj, "alpha", f32_val)?,
        dx: opt_track(obj, "dx", parse_dim)?,
        dy: opt_track(obj, "dy", parse_dim)?,
        scale_x: opt_track(obj, "scale_x", f32_val)?,
        scale_y: opt_track(obj, "scale_y", f32_val)?,
        zoom: obj.get("zoom").map(parse_zoom_track).transpose()?,
        color: opt_track(obj, "color", parse_color)?,
    };
    if let Some(clip_name) = obj.get("clip").and_then(Value::as_str) {
        let map = clips.ok_or_else(|| "nested 'clip' inside clip definition".to_owned())?;
        let base = map
            .get(clip_name)
            .ok_or_else(|| format!("unknown clip {clip_name:?}"))?;
        let delay = obj.get("delay_ms").and_then(as_f32).unwrap_or(0.0).max(0.0);
        return Ok(base.merge_shifted(delay, &overlay));
    }
    Ok(overlay)
}

fn parse_zoom_track(value: &Value) -> Result<ZoomTrack, String> {
    let curve = match value.get("curve").and_then(Value::as_str) {
        Some("exp") => ZoomCurve::Exp,
        Some("linear") | None => ZoomCurve::Linear,
        Some(other) => return Err(format!("unknown zoom curve {other:?}")),
    };
    let track = parse_track(value, parse_zoom_target)?;
    Ok(ZoomTrack { track, curve })
}

fn opt_ease(v: Option<&Value>) -> Result<Easing, String> {
    v.and_then(Value::as_str)
        .map_or(Ok(Easing::Linear), parse_easing)
}

fn parse_track<T: Copy>(
    value: &Value,
    parse_val: impl Fn(&Value) -> Result<T, String>,
) -> Result<Track<T>, String> {
    let two = |from: &Value, to: &Value, start: &Value, end: &Value, ease: Option<&Value>| {
        let start_ms = as_f32(start).ok_or_else(|| "invalid track start_ms".to_owned())?;
        let end_ms = as_f32(end).ok_or_else(|| "invalid track end_ms".to_owned())?;
        Ok(Track::two(
            parse_val(from)?,
            parse_val(to)?,
            start_ms,
            end_ms,
            opt_ease(ease)?,
        ))
    };
    if let Some(obj) = value.as_object() {
        let from = obj
            .get("from")
            .ok_or_else(|| "track object missing 'from'".to_owned())?;
        let to = obj
            .get("to")
            .ok_or_else(|| "track object missing 'to'".to_owned())?;
        let at = obj
            .get("at")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 2)
            .ok_or_else(|| "track object 'at' must be [start_ms, end_ms]".to_owned())?;
        return two(from, to, &at[0], &at[1], obj.get("ease"));
    }
    let arr = value
        .as_array()
        .ok_or_else(|| "track must be an array or object".to_owned())?;
    if arr.is_empty() {
        return Ok(Track::default());
    }
    // 5-tuple shorthand: [from, to, start_ms, end_ms, ease]
    if !arr[0].is_object() {
        if !(4..=5).contains(&arr.len()) {
            return Err("shorthand track must be [from, to, start_ms, end_ms, ease?]".to_owned());
        }
        return two(&arr[0], &arr[1], &arr[2], &arr[3], arr.get(4));
    }
    if arr.len() > MAX_KEYFRAMES {
        return Err(format!("track exceeds max {MAX_KEYFRAMES} keyframes"));
    }
    let mut kfs = Vec::with_capacity(arr.len());
    for item in arr {
        let kobj = item
            .as_object()
            .ok_or_else(|| "keyframe must be an object".to_owned())?;
        let ms = kobj
            .get("ms")
            .and_then(as_f32)
            .ok_or_else(|| "keyframe missing numeric 'ms'".to_owned())?;
        let v = kobj
            .get("v")
            .ok_or_else(|| "keyframe missing 'v'".to_owned())?;
        kfs.push(Keyframe::new(
            ms,
            parse_val(v)?,
            opt_ease(kobj.get("ease"))?,
        ));
    }
    kfs.sort_by(|a, b| a.ms.total_cmp(&b.ms));
    Ok(Track(kfs))
}

fn parse_dim(value: &Value) -> Result<Dim, String> {
    if let Some(s) = value.as_str() {
        return Dim::parse(s).ok_or_else(|| format!("invalid dimension {s:?}"));
    }
    if let Some(n) = as_f32(value) {
        return Ok(Dim::px(n));
    }
    Err(format!("invalid dimension value {value}"))
}

fn parse_zoom_target(value: &Value) -> Result<ZoomTarget, String> {
    if let Some("clear") = value.as_str() {
        return Ok(ZoomTarget::Clear);
    }
    as_f32(value)
        .filter(|v| *v > 0.0)
        .map(ZoomTarget::Factor)
        .ok_or_else(|| format!("invalid zoom target {value}"))
}

fn parse_color(value: &Value) -> Result<ColorSource, String> {
    let s = value
        .as_str()
        .ok_or_else(|| format!("color must be a string, got {value}"))?;
    match s {
        "$background" => Ok(ColorSource::Background),
        "$stem" => Ok(ColorSource::Stem),
        "$reflection" => Ok(ColorSource::Reflection),
        "$accent" => Ok(ColorSource::Accent),
        "$bar_background" => Ok(ColorSource::BarBackground),
        "$bar_fill" => Ok(ColorSource::BarFill),
        "$bar_border" => Ok(ColorSource::BarBorder),
        hex if hex.starts_with('#') => {
            let digits = &hex[1..];
            if !matches!(digits.len(), 6 | 8) {
                return Err(format!("invalid hex color {s:?}"));
            }
            let prefix = if digits.len() == 6 { 0xFF00_0000 } else { 0 };
            u32::from_str_radix(digits, 16)
                .map(|v| ColorSource::Literal(prefix | v))
                .map_err(|_| format!("invalid hex color {s:?}"))
        }
        other => Err(format!("unknown color token {other:?}")),
    }
}

fn parse_anchor(s: &str) -> Result<Anchor, String> {
    match s {
        "top_left" => Ok(Anchor::TopLeft),
        "top" => Ok(Anchor::Top),
        "top_right" => Ok(Anchor::TopRight),
        "left" => Ok(Anchor::Left),
        "center" => Ok(Anchor::Center),
        "right" => Ok(Anchor::Right),
        "bottom_left" => Ok(Anchor::BottomLeft),
        "bottom" => Ok(Anchor::Bottom),
        "bottom_right" => Ok(Anchor::BottomRight),
        "horizon_top" => Ok(Anchor::HorizonTop),
        "horizon_bottom" => Ok(Anchor::HorizonBottom),
        "bar" => Ok(Anchor::Bar),
        other => Err(format!("unknown anchor {other:?}")),
    }
}

fn parse_pivot(s: &str) -> Result<Pivot, String> {
    match s {
        "top_left" => Ok(Pivot::TopLeft),
        "top" => Ok(Pivot::Top),
        "top_right" => Ok(Pivot::TopRight),
        "left" => Ok(Pivot::Left),
        "center" => Ok(Pivot::Center),
        "right" => Ok(Pivot::Right),
        "bottom_left" => Ok(Pivot::BottomLeft),
        "bottom" => Ok(Pivot::Bottom),
        "bottom_right" => Ok(Pivot::BottomRight),
        other => Err(format!("unknown pivot {other:?}")),
    }
}

fn parse_easing(s: &str) -> Result<Easing, String> {
    match s {
        "linear" => Ok(Easing::Linear),
        "in_quad" => Ok(Easing::InQuad),
        "out_quad" => Ok(Easing::OutQuad),
        "in_out_quad" => Ok(Easing::InOutQuad),
        "out_cubic" => Ok(Easing::OutCubic),
        "in_out_cubic" => Ok(Easing::InOutCubic),
        other => Err(format!("unknown easing {other:?}")),
    }
}

fn as_f32(v: &Value) -> Option<f32> {
    v.as_f64().map(|n| n as f32).filter(|n| n.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client_render::resource_source::Resource;
    use std::collections::BTreeMap;

    #[test]
    fn stacks_pools_and_honors_replace() {
        let base_pool = r#"{"selection":"sequential","entries":[{"id":"horizon:a","weight":1}]}"#;
        let top_append = r#"{"entries":[{"id":"horizon:b","weight":3,"contexts":["reload"]},{"id":"horizon:c","weight":2,"contexts":["startup"]}]}"#;
        let tr_json = r#"{"timing":{"enter_ms":200,"min_dwell_ms":100},"layers":[]}"#;

        let tr_a = (
            "assets/horizon/transitions/a.json".to_owned(),
            Resource::bytes(tr_json.as_bytes().to_vec()),
        );
        let tr_b = (
            "assets/horizon/transitions/b.json".to_owned(),
            Resource::bytes(tr_json.as_bytes().to_vec()),
        );
        let tr_c = (
            "assets/horizon/transitions/c.json".to_owned(),
            Resource::bytes(tr_json.as_bytes().to_vec()),
        );
        let stacked = ResourceSource::layered_stack(
            BTreeMap::from([
                (
                    POOL_PATH.to_owned(),
                    Resource::bytes(top_append.as_bytes().to_vec()),
                ),
                tr_a.clone(),
                tr_b.clone(),
                tr_c,
            ]),
            BTreeMap::from([(
                POOL_PATH.to_owned(),
                vec![Resource::bytes(base_pool.as_bytes().to_vec())],
            )]),
            ResourceSource::default(),
        );
        let pool = load(&stacked).expect("merged pool");
        assert_eq!(pool.selection, SelectionMode::Sequential);
        assert_eq!(pool.entries.len(), 3);
        assert_eq!(pool.entries[0].id, "horizon:a");
        assert_eq!(
            pool.entries[0].contexts,
            CONTEXT_RELOAD | CONTEXT_SHADER | CONTEXT_STARTUP
        );
        assert_eq!(pool.entries[1].id, "horizon:b");
        assert_eq!(pool.entries[1].weight, 3);
        assert_eq!(pool.entries[1].contexts, CONTEXT_RELOAD);
        assert_eq!(pool.entries[2].id, "horizon:c");
        assert_eq!(pool.entries[2].weight, 2);
        assert_eq!(pool.entries[2].contexts, CONTEXT_STARTUP);

        let top_replace = r#"{"replace":true,"selection":"first","entries":[{"id":"horizon:b"}]}"#;
        let replaced = ResourceSource::layered_stack(
            BTreeMap::from([
                (
                    POOL_PATH.to_owned(),
                    Resource::bytes(top_replace.as_bytes().to_vec()),
                ),
                tr_a,
                tr_b,
            ]),
            BTreeMap::from([(
                POOL_PATH.to_owned(),
                vec![Resource::bytes(base_pool.as_bytes().to_vec())],
            )]),
            ResourceSource::default(),
        );
        let pool = load(&replaced).expect("replaced pool");
        assert_eq!(pool.selection, SelectionMode::First);
        assert_eq!(pool.entries.len(), 1);
        assert_eq!(pool.entries[0].id, "horizon:b");

        let bad_replace = r#"{"replace":true,"entries":"oops"}"#;
        let preserved = ResourceSource::layered_stack(
            BTreeMap::from([
                (
                    POOL_PATH.to_owned(),
                    Resource::bytes(bad_replace.as_bytes().to_vec()),
                ),
                (
                    "assets/horizon/transitions/a.json".to_owned(),
                    Resource::bytes(tr_json.as_bytes().to_vec()),
                ),
            ]),
            BTreeMap::from([(
                POOL_PATH.to_owned(),
                vec![Resource::bytes(base_pool.as_bytes().to_vec())],
            )]),
            ResourceSource::default(),
        );
        let pool = load(&preserved).expect("malformed replace keeps lower pool");
        assert_eq!(pool.entries.len(), 1);
        assert_eq!(pool.entries[0].id, "horizon:a");

        let empty_replace = r#"{"replace":true,"entries":[]}"#;
        let cleared = ResourceSource::layered_stack(
            BTreeMap::from([(
                POOL_PATH.to_owned(),
                Resource::bytes(empty_replace.as_bytes().to_vec()),
            )]),
            BTreeMap::from([(
                POOL_PATH.to_owned(),
                vec![Resource::bytes(base_pool.as_bytes().to_vec())],
            )]),
            ResourceSource::default(),
        );
        assert!(load(&cleared).is_none());
    }

    #[test]
    fn expands_clips_with_delay_and_overrides() {
        let json = r#"{
            "clips": {
                "drop": {
                    "alpha": [0, 1, 0, 50, "linear"],
                    "dy": [{"ms": 0, "v": "-2u"}, {"ms": 100, "v": "0", "ease": "in_quad"}]
                }
            },
            "layers": [{
                "type": "rect",
                "color": "$stem",
                "w": "2u",
                "h": "2u",
                "enter": { "clip": "drop", "delay_ms": 110, "alpha": [0.5, 1, 0, 20, "linear"] }
            }]
        }"#;
        let spec = parse_transition_bytes(json.as_bytes()).unwrap();
        let enter = spec.scene.layers[0].enter.as_ref().unwrap();
        let dy = enter.dy.as_ref().unwrap();
        assert_eq!(dy.0[0].ms, 110.0);
        assert_eq!(dy.0[1].ms, 210.0);
        let alpha = enter.alpha.as_ref().unwrap();
        assert_eq!(alpha.0[0].ms, 0.0);
        assert_eq!(alpha.0[0].value, 0.5);
    }

    #[test]
    fn validates_safety_caps_and_skips_malformed_entries() {
        let oversized = r#"{
            "timing": { "enter_ms": 99999, "min_total_ms": 99999, "full_hold_ms": 99999, "bar_clear_ms": 99999, "exit_ms": 99999 },
            "layers": []
        }"#;
        let spec = parse_transition_bytes(oversized.as_bytes()).unwrap();
        assert_eq!(spec.timing.enter_ms, 1500);
        assert_eq!(spec.timing.min_total_ms, 2000);
        assert_eq!(spec.timing.full_hold_ms, 500);
        assert_eq!(spec.timing.bar_clear_ms, 1500);
        assert_eq!(spec.timing.exit_ms, 2000);

        let too_many_layers = serde_json::json!({
            "layers": vec![serde_json::json!({"type":"rect","w":"1u","h":"1u"}); MAX_LAYERS + 1]
        });
        assert!(parse_transition_value(&too_many_layers).is_err());

        let too_deep = (0..=MAX_DEPTH + 1).fold(
            serde_json::json!({"type":"rect","w":"1u","h":"1u"}),
            |child, _| serde_json::json!({"type":"group","children":[child]}),
        );
        assert!(parse_transition_value(&serde_json::json!({"layers":[too_deep]})).is_err());

        let too_many_kfs = (0..=MAX_KEYFRAMES)
            .map(|i| serde_json::json!({"ms": i * 10, "v": 1.0}))
            .collect::<Vec<_>>();
        let kf_doc = serde_json::json!({
            "layers":[{"type":"rect","w":"1u","h":"1u","enter":{"alpha": too_many_kfs}}]
        });
        assert!(parse_transition_value(&kf_doc).is_err());

        let bad_flipbook = serde_json::json!({
            "layers": [{"type": "sprite", "sprite": "test:gui/bar", "frames": {"count": 0}}]
        });
        assert!(parse_transition_value(&bad_flipbook).is_err());

        let overflow_dim = serde_json::json!({
            "layers": [{"type": "rect", "w": 1e100, "h": "1u"}]
        });
        assert!(parse_transition_value(&overflow_dim).is_err());

        // Pool skips bad, zero-weight, and invalid-weight entries; clamps huge u64 weight to MAX_WEIGHT.
        let src = ResourceSource::indexed(BTreeMap::from([
            (
                POOL_PATH.to_owned(),
                Resource::bytes(
                    br#"{"entries":[
                        {"id":"horizon:bad"},
                        {"id":"horizon:zero","weight":0},
                        {"id":"horizon:good","weight":4294967296}
                    ]}"#
                    .to_vec(),
                ),
            ),
            (
                "assets/horizon/transitions/bad.json".to_owned(),
                Resource::bytes(b"{not json".to_vec()),
            ),
            (
                "assets/horizon/transitions/zero.json".to_owned(),
                Resource::bytes(br#"{"layers":[]}"#.to_vec()),
            ),
            (
                "assets/horizon/transitions/good.json".to_owned(),
                Resource::bytes(
                    br#"{"opaque_during_hold":false,"block_input":false,"layers":[]}"#.to_vec(),
                ),
            ),
        ]));
        let pool = load(&src).expect("valid entry kept");
        assert_eq!(pool.entries.len(), 1);
        assert_eq!(pool.entries[0].id, "horizon:good");
        assert_eq!(pool.entries[0].weight, MAX_WEIGHT);
        assert!(!pool.entries[0].spec.scene.opaque_during_hold);
        assert!(!pool.entries[0].spec.scene.block_input);
    }

    #[test]
    fn parses_all_doc_mini_examples() {
        let doc = include_str!("../../../../docs/reload-transitions.md").replace("\r\n", "\n");
        let mut count = 0usize;
        for chunk in doc.split("```json\n").skip(1) {
            let body = chunk.split("\n```").next().unwrap();
            let val: Value = serde_json::from_str(body).expect("valid doc JSON");
            if val.get("pack").is_some() {
                assert!(val["pack"]["min_format"].is_array());
            } else if val.get("entries").is_some() {
                assert!(val.get("selection").is_some());
            } else {
                parse_transition_value(&val).expect("doc mini example parses");
            }
            count += 1;
        }
        assert_eq!(
            count, 5,
            "expected 5 JSON mini examples in reload-transitions.md"
        );
    }
}
