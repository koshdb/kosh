use std::cell::Cell;

use gpui::{
    Bounds, ContentMask, FillOptions, Hsla, Path, PathBuilder, PathStyle, Pixels, StrokeOptions,
    Window, point, px,
};

/// Standard cubic Bézier handle ratio approximating a 90-degree circular arc.
pub(super) const KAPPA: f32 = 0.552_284_8;

/// Shared per-frame layout metrics populated during GPUI `prepaint` and consumed during `paint`.
#[derive(Clone, Copy, Default)]
pub(super) struct ActiveTabSurfaceState {
    pub(super) viewport: Option<Bounds<Pixels>>,
    pub(super) active_tab: Option<Bounds<Pixels>>,
    pub(super) is_first_tab: bool,
}

pub(super) type SharedSurfaceState = std::rc::Rc<Cell<ActiveTabSurfaceState>>;

/// Parameters needed to compute surface geometry for a flared `TabBar`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TabSurfaceInput {
    pub(super) vp_left: f32,
    pub(super) vp_top: f32,
    pub(super) vp_right: f32,
    pub(super) vp_bottom: f32,
    pub(super) active: Option<ActiveRect>,
    pub(super) is_first_tab: bool,
    pub(super) radius: f32,
    pub(super) panel_radius: f32,
    pub(super) panel_gap: f32,
    pub(super) round_bar_tl: bool,
    pub(super) round_bar_tr: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ActiveRect {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) right: f32,
    pub(super) bottom: f32,
}

/// Directed cubic Bézier segment approximating a quarter circle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct QuarterCurve {
    pub(super) from: [f32; 2],
    pub(super) cp1: [f32; 2],
    pub(super) cp2: [f32; 2],
    pub(super) to: [f32; 2],
}

impl QuarterCurve {
    /// Bottom-left concave flare from tip `(wall_x - r, base_y)` up to wall `(wall_x, base_y - r)`.
    pub(super) fn left_flare(wall_x: f32, base_y: f32, r: f32) -> Self {
        let off = r * (1.0 - KAPPA);
        Self {
            from: [wall_x - r, base_y],
            cp1: [wall_x - off, base_y],
            cp2: [wall_x, base_y - off],
            to: [wall_x, base_y - r],
        }
    }

    /// Top-left rounded corner from `(left_x, top_y + r)` up to `(left_x + r, top_y)`.
    pub(super) fn top_left(left_x: f32, top_y: f32, r: f32) -> Self {
        let off = r * (1.0 - KAPPA);
        Self {
            from: [left_x, top_y + r],
            cp1: [left_x, top_y + off],
            cp2: [left_x + off, top_y],
            to: [left_x + r, top_y],
        }
    }

    /// Top-right rounded corner from `(right_x - r, top_y)` down to `(right_x, top_y + r)`.
    pub(super) fn top_right(right_x: f32, top_y: f32, r: f32) -> Self {
        let off = r * (1.0 - KAPPA);
        Self {
            from: [right_x - r, top_y],
            cp1: [right_x - off, top_y],
            cp2: [right_x, top_y + off],
            to: [right_x, top_y + r],
        }
    }

    /// Bottom-right concave flare from wall `(wall_x, base_y - r)` down to tip `(wall_x + r, base_y)`.
    pub(super) fn right_flare(wall_x: f32, base_y: f32, r: f32) -> Self {
        let off = r * (1.0 - KAPPA);
        Self {
            from: [wall_x, base_y - r],
            cp1: [wall_x, base_y - off],
            cp2: [wall_x + off, base_y],
            to: [wall_x + r, base_y],
        }
    }

    pub(super) fn reversed(self) -> Self {
        Self {
            from: self.to,
            cp1: self.cp2,
            cp2: self.cp1,
            to: self.from,
        }
    }

    fn emit_to(self, builder: &mut PathBuilder) {
        builder.cubic_bezier_to(
            point(px(self.to[0]), px(self.to[1])),
            point(px(self.cp1[0]), px(self.cp1[1])),
            point(px(self.cp2[0]), px(self.cp2[1])),
        );
    }
}

/// Computed single-pass geometry for the `TabBar` viewport background, active tab silhouette,
/// and continuous 1px border stroke.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TabBarSurfaceGeometry {
    pub(super) vp_left: f32,
    pub(super) vp_top: f32,
    pub(super) vp_right: f32,
    pub(super) vp_bottom: f32,
    /// Stroke centerline for the bottom horizontal bar border (`vp_bottom - 0.5`).
    pub(super) s_b: f32,
    pub(super) bar_tl: f32,
    pub(super) bar_tr: f32,
    pub(super) active: Option<ActiveTabCurveSpec>,
}

/// Centerline coordinates and corner arcs shared between bar complement fills, active tab fill,
/// and the continuous 1px border stroke.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ActiveTabCurveSpec {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) right: f32,
    pub(super) bottom: f32,
    pub(super) is_first_tab: bool,
    pub(super) draw_top_left_arc_in_stroke: bool,
    /// Left vertical border centerline (`left + 0.5`).
    pub(super) s_l: f32,
    /// Top border centerline (`top + 0.5`).
    pub(super) s_t: f32,
    /// Right vertical border centerline (`right - 0.5`).
    pub(super) s_r: f32,
    /// Outer fill top-left radius (`tl` outer).
    pub(super) tl: f32,
    /// Outer fill top-right radius (`tr` outer).
    pub(super) tr: f32,
    /// Stroke centerline top-left radius (`(tl - 0.5).max(0.0)`).
    pub(super) r_tl: f32,
    /// Stroke centerline top-right radius (`(tr - 0.5).max(0.0)`).
    pub(super) r_tr: f32,
    /// Concave bottom-left flare radius along stroke centerline (`0.0` for first tab or sharp mode).
    pub(super) fl: f32,
    /// Concave bottom-right flare radius along stroke centerline (`0.0` in sharp mode).
    pub(super) fr: f32,
    /// Leftmost X reached by bar-complement polygons (safe against scroll clipping).
    pub(super) outer_left: f32,
    /// Rightmost X reached by bar-complement polygons (safe against scroll clipping).
    pub(super) outer_right: f32,
}

impl ActiveTabCurveSpec {
    pub(super) fn left_flare(&self, s_b: f32) -> QuarterCurve {
        QuarterCurve::left_flare(self.s_l, s_b, self.fl)
    }

    pub(super) fn top_left_arc(&self, left_x: f32, radius: f32, top_y: f32) -> QuarterCurve {
        QuarterCurve::top_left(left_x, top_y, radius)
    }

    pub(super) fn top_right_arc(&self) -> QuarterCurve {
        QuarterCurve::top_right(self.s_r, self.s_t, self.r_tr)
    }

    pub(super) fn right_flare(&self, s_b: f32) -> QuarterCurve {
        QuarterCurve::right_flare(self.s_r, s_b, self.fr)
    }
}

/// Tessellated GPUI fill & stroke paths generated from [`TabBarSurfaceGeometry`].
pub(super) struct TabSurfacePaths {
    pub(super) left_bar_fill: Option<Path<Pixels>>,
    pub(super) right_bar_fill: Option<Path<Pixels>>,
    pub(super) active_tab_fill: Option<Path<Pixels>>,
    pub(super) border_stroke: Option<Path<Pixels>>,
}

/// Compute tab bar flare radius cleanly capped relative to tab height.
pub(super) fn compute_flare_radius(theme_radius: f32, bar_height: f32) -> f32 {
    let r = theme_radius.max(0.0);
    if r <= 0.5 || bar_height <= 1.0 {
        0.0
    } else {
        r.min(bar_height * 0.35).min(8.0)
    }
}

impl TabBarSurfaceGeometry {
    pub(super) fn compute(input: TabSurfaceInput) -> Self {
        let vp_w = (input.vp_right - input.vp_left).max(0.0);
        let vp_h = (input.vp_bottom - input.vp_top).max(0.0);
        let half = 0.5_f32;
        let s_b = input.vp_bottom - half;

        let panel_r = input.panel_radius.max(0.0);
        let bar_tl = if input.round_bar_tl {
            panel_r.min(vp_h * 0.5).min(vp_w * 0.5)
        } else {
            0.0
        };
        let bar_tr = if input.round_bar_tr {
            panel_r.min(vp_h * 0.5).min(vp_w * 0.5)
        } else {
            0.0
        };

        let active = input.active.and_then(|rect| {
            let w = rect.right - rect.left;
            let top = rect.top.max(input.vp_top);
            let bottom = input.vp_bottom;
            let h = bottom - top;
            if w < 2.0 || h < 2.0 {
                return None;
            }

            let raw_flare = compute_flare_radius(input.radius, h);
            if rect.right + raw_flare < input.vp_left - 2.0
                || rect.left - raw_flare > input.vp_right + 2.0
            {
                return None;
            }

            let max_top_w = (w * 0.45).max(0.0);
            let max_top_h = (h * 0.5).max(0.0);

            let tl = if input.is_first_tab {
                panel_r.min(max_top_h).min(max_top_w)
            } else if input.radius <= 0.5 {
                0.0
            } else {
                input.radius.max(0.0).min(max_top_h).min(max_top_w)
            };
            let tr = if input.radius <= 0.5 {
                0.0
            } else {
                input.radius.max(0.0).min(max_top_h).min(max_top_w)
            };

            let s_l = rect.left + half;
            let s_t = top + half;
            let s_r = (rect.right - half).max(s_l);

            let mut r_tl = if input.is_first_tab {
                tl
            } else {
                (tl - half).max(0.0)
            };
            let mut r_tr = (tr - half).max(0.0);

            // Prevent TL + TR arcs from crossing on very narrow tabs.
            let max_horiz_center = (s_r - s_l).max(0.0);
            if r_tl + r_tr > max_horiz_center && (r_tl + r_tr) > 0.0 {
                let scale = max_horiz_center / (r_tl + r_tr);
                r_tl *= scale;
                r_tr *= scale;
            }

            // Guarantee flares never collide vertically with top corners even on tiny tabs.
            let vert_span = (s_b - s_t).max(0.0);
            let fl = if input.is_first_tab {
                0.0
            } else {
                raw_flare.min((vert_span - r_tl).max(0.0))
            };
            let fr = raw_flare.min((vert_span - r_tr).max(0.0));

            let outer_left = input.vp_left.min(rect.left - fl) - 1.0;
            let outer_right = input.vp_right.max(rect.right + fr) + 1.0;

            Some(ActiveTabCurveSpec {
                left: rect.left,
                top,
                right: rect.right,
                bottom,
                is_first_tab: input.is_first_tab,
                draw_top_left_arc_in_stroke: input.is_first_tab
                    && input.panel_gap <= 0.01
                    && tl > 0.5,
                s_l,
                s_t,
                s_r,
                tl,
                tr,
                r_tl,
                r_tr,
                fl,
                fr,
                outer_left,
                outer_right,
            })
        });

        Self {
            vp_left: input.vp_left,
            vp_top: input.vp_top,
            vp_right: input.vp_right,
            vp_bottom: input.vp_bottom,
            s_b,
            bar_tl,
            bar_tr,
            active,
        }
    }

    pub(super) fn build_paths(&self, tolerance: f32) -> TabSurfacePaths {
        let Some(spec) = self.active else {
            return build_plain_bar_paths(self, tolerance);
        };

        TabSurfacePaths {
            left_bar_fill: build_left_bar_complement(self, &spec, tolerance),
            right_bar_fill: build_right_bar_complement(self, &spec, tolerance),
            active_tab_fill: build_active_tab_fill(self, &spec, tolerance),
            border_stroke: build_continuous_border_stroke(self, &spec, tolerance),
        }
    }
}

fn fill_builder(tolerance: f32) -> PathBuilder {
    PathBuilder::fill().with_style(PathStyle::Fill(
        FillOptions::default().with_tolerance(tolerance),
    ))
}

fn stroke_builder(tolerance: f32) -> PathBuilder {
    PathBuilder::stroke(px(1.0)).with_style(PathStyle::Stroke(
        StrokeOptions::default()
            .with_line_width(1.0)
            .with_tolerance(tolerance),
    ))
}

/// Tessellation tolerance tuned inversely to display scale so curves remain smooth at 1x, 1.5x, and 2x+.
pub(super) fn curve_tolerance_for_scale(scale_factor: f32) -> f32 {
    (0.04 / scale_factor.max(1.0)).clamp(0.01, 0.04)
}

/// Paint the entire flared `TabBar` viewport surface (`tab_bar` complements, non-overlapping
/// `tab_active` silhouette + flares, and continuous 1px border stroke), clipped cleanly to `viewport`.
pub(super) fn paint_tab_bar_surface(
    viewport: Bounds<Pixels>,
    state: ActiveTabSurfaceState,
    round_bar_tl: bool,
    round_bar_tr: bool,
    tab_bar_color: Hsla,
    tab_active_color: Hsla,
    border_color: Hsla,
    theme_radius: Pixels,
    panel_radius: Pixels,
    panel_gap: Pixels,
    window: &mut Window,
) {
    let input = TabSurfaceInput {
        vp_left: f32::from(viewport.origin.x),
        vp_top: f32::from(viewport.origin.y),
        vp_right: f32::from(viewport.origin.x + viewport.size.width),
        vp_bottom: f32::from(viewport.origin.y + viewport.size.height),
        active: state.active_tab.map(|b| ActiveRect {
            left: f32::from(b.origin.x),
            top: f32::from(b.origin.y),
            right: f32::from(b.origin.x + b.size.width),
            bottom: f32::from(b.origin.y + b.size.height),
        }),
        is_first_tab: state.is_first_tab,
        radius: f32::from(theme_radius),
        panel_radius: f32::from(panel_radius),
        panel_gap: f32::from(panel_gap),
        round_bar_tl,
        round_bar_tr,
    };

    let geom = TabBarSurfaceGeometry::compute(input);
    let tolerance = curve_tolerance_for_scale(window.scale_factor());
    let paths = geom.build_paths(tolerance);

    window.with_content_mask(Some(ContentMask { bounds: viewport }), |window| {
        if let Some(path) = paths.left_bar_fill {
            window.paint_path(path, tab_bar_color);
        }
        if let Some(path) = paths.right_bar_fill {
            window.paint_path(path, tab_bar_color);
        }
        if let Some(path) = paths.active_tab_fill {
            window.paint_path(path, tab_active_color);
        }
        if let Some(path) = paths.border_stroke {
            window.paint_path(path, border_color);
        }
    });
}

fn build_plain_bar_paths(geom: &TabBarSurfaceGeometry, tolerance: f32) -> TabSurfacePaths {
    if geom.vp_right <= geom.vp_left || geom.vp_bottom <= geom.vp_top {
        return TabSurfacePaths {
            left_bar_fill: None,
            right_bar_fill: None,
            active_tab_fill: None,
            border_stroke: None,
        };
    }

    let mut fill = fill_builder(tolerance);
    if geom.bar_tl > 0.5 {
        fill.move_to(point(px(geom.vp_left), px(geom.vp_top + geom.bar_tl)));
        QuarterCurve::top_left(geom.vp_left, geom.vp_top, geom.bar_tl).emit_to(&mut fill);
    } else {
        fill.move_to(point(px(geom.vp_left), px(geom.vp_top)));
    }

    if geom.bar_tr > 0.5 {
        fill.line_to(point(px(geom.vp_right - geom.bar_tr), px(geom.vp_top)));
        QuarterCurve::top_right(geom.vp_right, geom.vp_top, geom.bar_tr).emit_to(&mut fill);
    } else {
        fill.line_to(point(px(geom.vp_right), px(geom.vp_top)));
    }

    fill.line_to(point(px(geom.vp_right), px(geom.vp_bottom)));
    fill.line_to(point(px(geom.vp_left), px(geom.vp_bottom)));
    fill.close();

    let mut stroke = stroke_builder(tolerance);
    stroke.move_to(point(px(geom.vp_left), px(geom.s_b)));
    stroke.line_to(point(px(geom.vp_right), px(geom.s_b)));

    TabSurfacePaths {
        left_bar_fill: fill.build().ok(),
        right_bar_fill: None,
        active_tab_fill: None,
        border_stroke: stroke.build().ok(),
    }
}

fn build_left_bar_complement(
    geom: &TabBarSurfaceGeometry,
    spec: &ActiveTabCurveSpec,
    tolerance: f32,
) -> Option<Path<Pixels>> {
    // When the first tab starts flush with the viewport edge, nothing lies to its left.
    if spec.is_first_tab && spec.left <= geom.vp_left + 0.25 {
        return None;
    }

    let mut b = fill_builder(tolerance);
    if geom.bar_tl > 0.5 && spec.left - spec.fl > geom.vp_left + geom.bar_tl {
        b.move_to(point(px(spec.outer_left), px(geom.vp_top + geom.bar_tl)));
        if spec.outer_left < geom.vp_left {
            b.line_to(point(px(geom.vp_left), px(geom.vp_top + geom.bar_tl)));
        }
        QuarterCurve::top_left(geom.vp_left, geom.vp_top, geom.bar_tl).emit_to(&mut b);
    } else {
        b.move_to(point(px(spec.outer_left), px(geom.vp_top)));
    }

    let join_x = if spec.is_first_tab {
        spec.left + spec.tl
    } else {
        spec.s_l + spec.r_tl
    };
    b.line_to(point(px(join_x), px(geom.vp_top)));

    if spec.is_first_tab {
        if spec.tl > 0.5 {
            spec.top_left_arc(spec.left, spec.tl, spec.top)
                .reversed()
                .emit_to(&mut b);
        }
        b.line_to(point(px(spec.left), px(geom.vp_bottom)));
    } else {
        if spec.r_tl > 0.5 {
            b.line_to(point(px(spec.s_l + spec.r_tl), px(spec.s_t)));
            spec.top_left_arc(spec.s_l, spec.r_tl, spec.s_t)
                .reversed()
                .emit_to(&mut b);
        } else {
            b.line_to(point(px(spec.s_l), px(spec.s_t)));
        }

        if spec.fl > 0.5 {
            b.line_to(point(px(spec.s_l), px(geom.s_b - spec.fl)));
            spec.left_flare(geom.s_b).reversed().emit_to(&mut b);
            b.line_to(point(px(spec.s_l - spec.fl), px(geom.vp_bottom)));
        } else {
            b.line_to(point(px(spec.s_l), px(geom.vp_bottom)));
        }
    }

    b.line_to(point(px(spec.outer_left), px(geom.vp_bottom)));
    b.close();
    b.build().ok()
}

fn build_right_bar_complement(
    geom: &TabBarSurfaceGeometry,
    spec: &ActiveTabCurveSpec,
    tolerance: f32,
) -> Option<Path<Pixels>> {
    let mut b = fill_builder(tolerance);
    b.move_to(point(px(spec.s_r - spec.r_tr), px(geom.vp_top)));

    if geom.bar_tr > 0.5 && spec.right + spec.fr < geom.vp_right - geom.bar_tr {
        b.line_to(point(px(geom.vp_right - geom.bar_tr), px(geom.vp_top)));
        QuarterCurve::top_right(geom.vp_right, geom.vp_top, geom.bar_tr).emit_to(&mut b);
        if spec.outer_right > geom.vp_right {
            b.line_to(point(px(spec.outer_right), px(geom.vp_top + geom.bar_tr)));
        }
    } else {
        b.line_to(point(px(spec.outer_right), px(geom.vp_top)));
    }

    b.line_to(point(px(spec.outer_right), px(geom.vp_bottom)));

    if spec.fr > 0.5 {
        b.line_to(point(px(spec.s_r + spec.fr), px(geom.vp_bottom)));
        b.line_to(point(px(spec.s_r + spec.fr), px(geom.s_b)));
        spec.right_flare(geom.s_b).reversed().emit_to(&mut b);
    } else {
        b.line_to(point(px(spec.s_r), px(geom.vp_bottom)));
    }

    if spec.r_tr > 0.5 {
        b.line_to(point(px(spec.s_r), px(spec.s_t + spec.r_tr)));
        spec.top_right_arc().reversed().emit_to(&mut b);
        b.line_to(point(px(spec.s_r - spec.r_tr), px(geom.vp_top)));
    } else {
        b.line_to(point(px(spec.s_r), px(spec.s_t)));
        b.line_to(point(px(spec.s_r), px(geom.vp_top)));
    }

    b.close();
    b.build().ok()
}

fn build_active_tab_fill(
    geom: &TabBarSurfaceGeometry,
    spec: &ActiveTabCurveSpec,
    tolerance: f32,
) -> Option<Path<Pixels>> {
    let mut b = fill_builder(tolerance);

    if spec.is_first_tab {
        b.move_to(point(px(spec.left), px(geom.vp_bottom)));
        if spec.tl > 0.5 {
            b.line_to(point(px(spec.left), px(spec.top + spec.tl)));
            spec.top_left_arc(spec.left, spec.tl, spec.top)
                .emit_to(&mut b);
        } else {
            b.line_to(point(px(spec.left), px(spec.top)));
        }
        b.line_to(point(px(spec.left + spec.tl.max(0.0)), px(spec.s_t)));
    } else if spec.fl > 0.5 {
        b.move_to(point(px(spec.s_l - spec.fl), px(geom.vp_bottom)));
        b.line_to(point(px(spec.s_l - spec.fl), px(geom.s_b)));
        spec.left_flare(geom.s_b).emit_to(&mut b);
        b.line_to(point(px(spec.s_l), px(spec.s_t + spec.r_tl)));
        if spec.r_tl > 0.5 {
            spec.top_left_arc(spec.s_l, spec.r_tl, spec.s_t)
                .emit_to(&mut b);
        }
    } else {
        b.move_to(point(px(spec.s_l), px(geom.vp_bottom)));
        b.line_to(point(px(spec.s_l), px(spec.s_t + spec.r_tl)));
        if spec.r_tl > 0.5 {
            spec.top_left_arc(spec.s_l, spec.r_tl, spec.s_t)
                .emit_to(&mut b);
        }
    }

    if spec.r_tr > 0.5 {
        b.line_to(point(px(spec.s_r - spec.r_tr), px(spec.s_t)));
        spec.top_right_arc().emit_to(&mut b);
    } else {
        b.line_to(point(px(spec.s_r), px(spec.s_t)));
    }

    if spec.fr > 0.5 {
        b.line_to(point(px(spec.s_r), px(geom.s_b - spec.fr)));
        spec.right_flare(geom.s_b).emit_to(&mut b);
        b.line_to(point(px(spec.s_r + spec.fr), px(geom.vp_bottom)));
    } else {
        b.line_to(point(px(spec.s_r), px(geom.vp_bottom)));
    }

    b.close();
    b.build().ok()
}

fn build_continuous_border_stroke(
    geom: &TabBarSurfaceGeometry,
    spec: &ActiveTabCurveSpec,
    tolerance: f32,
) -> Option<Path<Pixels>> {
    let mut b = stroke_builder(tolerance);

    if spec.is_first_tab {
        if spec.draw_top_left_arc_in_stroke {
            let r = (spec.tl - 0.5).max(0.0);
            let arc = spec.top_left_arc(spec.left + 0.5, r, spec.s_t);
            b.move_to(point(px(arc.from[0]), px(arc.from[1])));
            arc.emit_to(&mut b);
        } else {
            b.move_to(point(px(spec.left + spec.tl), px(spec.s_t)));
        }
    } else {
        b.move_to(point(px(spec.outer_left), px(geom.s_b)));
        if spec.fl > 0.5 {
            let flare = spec.left_flare(geom.s_b);
            b.line_to(point(px(flare.from[0]), px(flare.from[1])));
            flare.emit_to(&mut b);
        } else {
            b.line_to(point(px(spec.s_l), px(geom.s_b)));
        }

        b.line_to(point(px(spec.s_l), px(spec.s_t + spec.r_tl)));
        if spec.r_tl > 0.5 {
            spec.top_left_arc(spec.s_l, spec.r_tl, spec.s_t)
                .emit_to(&mut b);
        }
    }

    b.line_to(point(px(spec.s_r - spec.r_tr), px(spec.s_t)));
    if spec.r_tr > 0.5 {
        spec.top_right_arc().emit_to(&mut b);
    }

    if spec.fr > 0.5 {
        let flare = spec.right_flare(geom.s_b);
        b.line_to(point(px(flare.from[0]), px(flare.from[1])));
        flare.emit_to(&mut b);
    } else {
        b.line_to(point(px(spec.s_r), px(geom.s_b)));
    }

    b.line_to(point(px(spec.outer_right), px(geom.s_b)));
    b.build().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_input(is_first_tab: bool, radius: f32, panel_radius: f32) -> TabSurfaceInput {
        TabSurfaceInput {
            vp_left: 0.0,
            vp_top: 0.0,
            vp_right: 600.0,
            vp_bottom: 32.0,
            active: Some(ActiveRect {
                left: if is_first_tab { 0.0 } else { 120.0 },
                top: 0.0,
                right: if is_first_tab { 120.0 } else { 240.0 },
                bottom: 32.0,
            }),
            is_first_tab,
            radius,
            panel_radius,
            panel_gap: 4.0,
            round_bar_tl: true,
            round_bar_tr: true,
        }
    }

    #[test]
    fn sharp_mode_has_zero_radii_and_zero_flares() {
        let geom = TabBarSurfaceGeometry::compute(sample_input(false, 0.0, 0.0));
        let spec = geom.active.expect("active spec");
        assert_eq!(spec.tl, 0.0);
        assert_eq!(spec.tr, 0.0);
        assert_eq!(spec.r_tl, 0.0);
        assert_eq!(spec.r_tr, 0.0);
        assert_eq!(spec.fl, 0.0);
        assert_eq!(spec.fr, 0.0);
    }

    #[test]
    fn first_tab_suppresses_left_flare_and_uses_panel_radius() {
        let geom = TabBarSurfaceGeometry::compute(sample_input(true, 6.0, 14.0));
        let spec = geom.active.expect("active spec");
        assert_eq!(spec.fl, 0.0);
        assert_eq!(spec.tl, 14.0);
        assert_eq!(spec.tr, 6.0);
        assert_eq!(spec.fr, 6.0);
    }

    #[test]
    fn quarter_circle_flare_and_corner_arcs_match_circular_geometry() {
        let geom = TabBarSurfaceGeometry::compute(sample_input(false, 8.0, 8.0));
        let spec = geom.active.expect("active spec");
        let lf = spec.left_flare(geom.s_b);
        let rf = spec.right_flare(geom.s_b);
        let tl = spec.top_left_arc(spec.s_l, spec.r_tl, spec.s_t);
        let tr = spec.top_right_arc();

        assert_eq!(lf.cp1[1], lf.from[1]);
        assert_eq!(lf.cp2[0], lf.to[0]);
        assert_eq!(rf.cp1[0], rf.from[0]);
        assert_eq!(rf.cp2[1], rf.to[1]);

        let mid = |c: QuarterCurve| {
            [
                0.125 * c.from[0] + 0.375 * c.cp1[0] + 0.375 * c.cp2[0] + 0.125 * c.to[0],
                0.125 * c.from[1] + 0.375 * c.cp1[1] + 0.375 * c.cp2[1] + 0.125 * c.to[1],
            ]
        };

        let m_lf = mid(lf);
        let d_lf = ((m_lf[0] - (spec.s_l - spec.fl)).powi(2)
            + (m_lf[1] - (geom.s_b - spec.fl)).powi(2))
        .sqrt();
        assert!((d_lf - spec.fl).abs() < 0.05);

        let m_tl = mid(tl);
        let d_tl = ((m_tl[0] - (spec.s_l + spec.r_tl)).powi(2)
            + (m_tl[1] - (spec.s_t + spec.r_tl)).powi(2))
        .sqrt();
        assert!((d_tl - spec.r_tl).abs() < 0.05);

        let m_tr = mid(tr);
        let d_tr = ((m_tr[0] - (spec.s_r - spec.r_tr)).powi(2)
            + (m_tr[1] - (spec.s_t + spec.r_tr)).powi(2))
        .sqrt();
        assert!((d_tr - spec.r_tr).abs() < 0.05);
    }

    #[test]
    fn narrow_or_short_tab_clamps_without_crossing_arcs() {
        for is_first in [false, true] {
            let mut input = sample_input(is_first, 12.0, 14.0);
            input.vp_bottom = 20.0;
            input.active = Some(ActiveRect {
                left: if is_first { 0.0 } else { 100.0 },
                top: 0.0,
                right: if is_first { 20.0 } else { 118.0 },
                bottom: 20.0,
            });
            let geom = TabBarSurfaceGeometry::compute(input);
            let spec = geom.active.expect("active spec");
            assert!(spec.r_tl + spec.r_tr <= spec.s_r - spec.s_l + 0.001);
            if is_first {
                assert!(spec.left + spec.tl <= spec.s_r - spec.r_tr + 0.001);
            }
            assert!(spec.s_t + spec.r_tl <= geom.s_b - spec.fl + 0.001);
            assert!(spec.s_t + spec.r_tr <= geom.s_b - spec.fr + 0.001);
        }
    }

    #[test]
    fn reversed_curve_matches_endpoints_and_swaps_controls() {
        let geom = TabBarSurfaceGeometry::compute(sample_input(false, 8.0, 8.0));
        let spec = geom.active.expect("active spec");
        let lf = spec.left_flare(geom.s_b);
        let rev = lf.reversed();
        assert_eq!(rev.from, lf.to);
        assert_eq!(rev.to, lf.from);
        assert_eq!(rev.cp1, lf.cp2);
        assert_eq!(rev.cp2, lf.cp1);
    }

    #[test]
    fn offscreen_scrolled_active_tab_falls_back_to_plain_bar() {
        let mut input = sample_input(false, 8.0, 8.0);
        input.active = Some(ActiveRect {
            left: 700.0,
            top: 0.0,
            right: 820.0,
            bottom: 32.0,
        });
        let geom = TabBarSurfaceGeometry::compute(input);
        assert!(geom.active.is_none());
        let paths = geom.build_paths(curve_tolerance_for_scale(2.0));
        assert!(paths.left_bar_fill.is_some());
        assert!(paths.border_stroke.is_some());
    }

    #[test]
    fn tessellates_clean_paths_across_all_configurations_and_scales() {
        let cases = [
            // (is_first, active_left, active_right, radius, panel_radius, panel_gap, scale)
            (true, 0.0, 120.0, 0.0, 0.0, 0.0, 1.0),
            (true, 0.0, 120.0, 8.0, 12.0, 0.0, 1.5),
            (true, 0.0, 120.0, 8.0, 14.0, 4.0, 2.0),
            (false, 120.0, 240.0, 0.0, 0.0, 0.0, 1.0),
            (false, 120.0, 240.0, 8.0, 8.0, 4.0, 1.5),
            (false, 480.0, 580.0, 10.0, 12.0, 4.0, 2.0), // last tab before space
            (false, -20.0, 80.0, 8.0, 8.0, 4.0, 2.0),    // partially scrolled left
            (false, 540.0, 660.0, 8.0, 8.0, 4.0, 2.0),   // partially scrolled right
        ];

        for (is_first, left, right, radius, panel_radius, panel_gap, scale) in cases {
            let geom = TabBarSurfaceGeometry::compute(TabSurfaceInput {
                vp_left: 0.0,
                vp_top: 0.0,
                vp_right: 600.0,
                vp_bottom: 32.0,
                active: Some(ActiveRect {
                    left,
                    top: 0.0,
                    right,
                    bottom: 32.0,
                }),
                is_first_tab: is_first,
                radius,
                panel_radius,
                panel_gap,
                round_bar_tl: !is_first,
                round_bar_tr: true,
            });
            let paths = geom.build_paths(curve_tolerance_for_scale(scale));
            assert!(
                paths.active_tab_fill.is_some(),
                "missing active fill for case {is_first}/{radius}"
            );
            assert!(
                paths.right_bar_fill.is_some(),
                "missing right bar fill for case {is_first}/{radius}"
            );
            assert!(
                paths.border_stroke.is_some(),
                "missing border stroke for case {is_first}/{radius}"
            );
            if !(is_first && left <= 0.25) {
                assert!(paths.left_bar_fill.is_some(), "missing left bar fill");
            } else {
                assert!(
                    paths.left_bar_fill.is_none(),
                    "flush first tab should not build left bar fill"
                );
            }
        }
    }
}
