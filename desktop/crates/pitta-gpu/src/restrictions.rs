//! 属性状态落到视口上的胶水（与 state.rs 分开，便于单测属性解析与默认值）。

use crate::state::{PreviewState, Viewport};
use nsh_core::JsonValue;

/// 默认背景色（深灰 #1c1c1c），对应原型的 0.11 灰。
pub const DEFAULT_BACKGROUND: [f32; 4] = [0.11, 0.11, 0.11, 1.0];

/// 把属性片段合到当前视口：zoom/pan 来自 `state`，尺寸来自当前视口（natural 存在时覆盖），
/// 返回规范化后的视口、不透明度与背景色（sRGB 编码的 `[r, g, b, a]`）。
pub fn resolve(current: &Viewport, state: &PreviewState) -> (Viewport, f32, [f32; 4]) {
    let mut v = *current;
    if let Some(n) = state.natural {
        v.natural = (n.width, n.height);
    }
    v.zoom = state.zoom;
    v.pan = state.pan;
    v.one_to_one = state.one_to_one.unwrap_or(state.zoom == 0.0);
    if v.one_to_one {
        v.zoom = 0.0;
    }
    let v = v.normalized();
    let opacity = state.opacity.unwrap_or(1.0);
    let bg = match state.background {
        Some(c) => [c.r, c.g, c.b, c.a],
        None => DEFAULT_BACKGROUND,
    };
    (v, opacity, bg)
}

/// 属性名常量（TSX `gpuView` 的 props 与 Rust 渲染器约定）。
pub mod prop {
    /// 视图状态对象：`{zoom, pan, one_to_one?, opacity?, background?, natural?}`。
    pub const STATE: &str = "state";
}

/// 属性名是否为受支持的状态属性。
pub fn is_known_prop(name: &str) -> bool {
    matches!(name, prop::STATE | "zoom" | "opacity")
}

/// 从属性值提取状态：`state` 为对象；也接受顶层把 zoom/opacity 平铺在独立属性上的写法。
pub fn merge_state_into(
    base: &PreviewState,
    name: &str,
    value: Option<&JsonValue>,
) -> PreviewState {
    match (name, value) {
        (prop::STATE, Some(v)) => crate::state::parse_state(v),
        (prop::STATE, None) => PreviewState::default(),
        ("zoom", Some(v)) => {
            let mut s = *base;
            if let Some(z) = v.as_f64().filter(|z| z.is_finite() && *z >= 0.0) {
                s.zoom = z;
                s.one_to_one = Some(z == 0.0);
            }
            s
        }
        ("opacity", Some(v)) => {
            let mut s = *base;
            if let Some(o) = v.as_f64().filter(|o| o.is_finite()) {
                s.opacity = Some(o.clamp(0.0, 1.0) as f32);
            }
            s
        }
        _ => *base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::parse_state;

    fn vp() -> Viewport {
        Viewport::new_fit((1000.0, 640.0), (8000.0, 6000.0))
    }

    #[test]
    fn default_background_is_dark_gray_and_opaque() {
        let (v, op, bg) = resolve(&vp(), &PreviewState::default());
        assert_eq!(op, 1.0);
        assert!((bg[0] - 0.11).abs() < 0.01);
        assert_eq!(bg[3], 1.0);
        assert_eq!(v.zoom, 1.0);
        assert_eq!(v.pan, (0.0, 0.0));
    }

    #[test]
    fn state_object_overrides_zoom_pan_and_background() {
        let st = parse_state(&serde_json::json!({
            "zoom": 2.295, "pan": {"x": 40.678, "y": -20.339}, "background": "#ffffff", "opacity": 0.5
        }));
        let (v, op, bg) = resolve(&vp(), &st);
        assert!((v.zoom - 2.295).abs() < 1e-9);
        assert_eq!(v.pan, (40.678, -20.339));
        assert_eq!(op, 0.5);
        assert_eq!(bg, [1.0, 1.0, 1.0, 1.0]);
        assert!(!v.one_to_one);
    }

    #[test]
    fn zoom_zero_means_one_to_one() {
        let st = parse_state(&serde_json::json!({"zoom": 0.0}));
        let (v, _, _) = resolve(&vp(), &st);
        assert_eq!(v.zoom, 0.0);
        assert!(v.one_to_one);
        assert!((v.absolute_zoom() - 1.0).abs() < 1e-12);
        assert!((v.effective_zoom() - 1.0 / v.fit()).abs() < 1e-12);
    }

    #[test]
    fn one_to_one_flag_with_nonzero_zoom_is_snapped() {
        let st = parse_state(&serde_json::json!({"zoom": 3.0, "one_to_one": true}));
        let (v, _, _) = resolve(&vp(), &st);
        assert_eq!(v.zoom, 0.0);
        assert!(v.one_to_one);
    }

    #[test]
    fn natural_in_state_overrides_current_dimensions() {
        let st = parse_state(&serde_json::json!({"natural": {"width": 4000, "height": 3000}}));
        let (v, _, _) = resolve(&vp(), &st);
        assert_eq!(v.natural, (4000.0, 3000.0));
        assert!((v.fit() - ((640.0 - 32.0) / 3000.0)).abs() < 1e-12);
    }

    #[test]
    fn invalid_viewport_normalizes_to_fit_and_clears_pan() {
        let mut v = vp();
        v.container = (0.0, 0.0);
        let st = parse_state(&serde_json::json!({"zoom": 2.0, "pan": {"x": 100, "y": 100}}));
        let (v, _, _) = resolve(&v, &st);
        assert_eq!(v.zoom, 1.0);
        assert_eq!(v.pan, (0.0, 0.0));
        assert!(!v.one_to_one);
    }

    #[test]
    fn top_level_zoom_and_opacity_props_merge() {
        let base = PreviewState::default();
        let s = merge_state_into(&base, "zoom", Some(&serde_json::json!(2.295)));
        assert_eq!(s.zoom, 2.295);
        assert_eq!(s.one_to_one, Some(false));
        let s = merge_state_into(&s, "opacity", Some(&serde_json::json!(4.0)));
        assert_eq!(s.opacity, Some(1.0));
        let s = merge_state_into(&s, "zoom", None);
        assert_eq!(s.zoom, 2.295);
        assert!(is_known_prop("state"));
        assert!(!is_known_prop("unknown-prop"));
    }
}
