use std::{cell::Cell, rc::Rc};

use gpui::{
    div, prelude::FluentBuilder as _, px, AnyElement, App, Axis, Element, ElementId, Entity,
    GlobalElementId, InteractiveElement, IntoElement, MouseDownEvent, MouseUpEvent,
    ParentElement as _, Pixels, Point, Render, StatefulInteractiveElement, Styled as _, Window,
};

use crate::{dock::DockPlacement, ActiveTheme as _, AxisExt as _};

pub(crate) const HANDLE_SIZE: Pixels = px(2.);

/// Create a resize handle for a resizable panel.
pub(crate) fn resize_handle<T: 'static, E: 'static + Render>(
    id: impl Into<ElementId>,
    axis: Axis,
) -> ResizeHandle<T, E> {
    ResizeHandle::new(id, axis)
}

pub(crate) struct ResizeHandle<T: 'static, E: 'static + Render> {
    id: ElementId,
    axis: Axis,
    gap: Pixels,
    drag_value: Option<Rc<T>>,
    placement: Option<DockPlacement>,
    on_drag: Option<Rc<dyn Fn(&Point<Pixels>, &mut Window, &mut App) -> Entity<E>>>,
}

impl<T: 'static, E: 'static + Render> ResizeHandle<T, E> {
    fn new(id: impl Into<ElementId>, axis: Axis) -> Self {
        let id = id.into();
        Self {
            id: id.clone(),
            gap: px(0.),
            on_drag: None,
            drag_value: None,
            placement: None,
            axis,
        }
    }

    /// Set the panel gap between adjacent panels so the handle covers `gap + 4px` (2px overlap into each panel).
    pub(crate) fn gap(mut self, gap: Pixels) -> Self {
        self.gap = gap;
        self
    }

    pub(crate) fn on_drag(
        mut self,
        value: T,
        f: impl Fn(Rc<T>, &Point<Pixels>, &mut Window, &mut App) -> Entity<E> + 'static,
    ) -> Self {
        let value = Rc::new(value);
        self.drag_value = Some(value.clone());
        self.on_drag = Some(Rc::new(move |p, window, cx| {
            f(value.clone(), p, window, cx)
        }));
        self
    }

    pub(crate) fn placement(mut self, placement: DockPlacement) -> Self {
        self.placement = Some(placement);
        self
    }
}

#[derive(Default, Debug, Clone)]
struct ResizeHandleState {
    active: Cell<bool>,
}

impl ResizeHandleState {
    fn set_active(&self, active: bool) {
        self.active.set(active);
    }

    fn is_active(&self) -> bool {
        self.active.get()
    }
}

impl<T: 'static, E: 'static + Render> IntoElement for ResizeHandle<T, E> {
    type Element = ResizeHandle<T, E>;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl<T: 'static, E: 'static + Render> Element for ResizeHandle<T, E> {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        const EDGE_OVERLAP: Pixels = px(5.);
        let panel_gap = self.gap.max(px(0.));
        // Total interactive thickness & highlight band = gap + 10px (5px overlapping into each adjacent panel)
        // so split handles are effortless to acquire on both 1x and Retina displays.
        let hit_thickness = panel_gap + EDGE_OVERLAP * 2.;
        let leading_offset = -(panel_gap + EDGE_OVERLAP);
        let axis = self.axis;

        window.with_element_state(id.unwrap(), |state, window| {
            let state = state.unwrap_or(ResizeHandleState::default());

            let zero_gap = self.gap <= px(0.1);
            let band_bg = if state.is_active() {
                cx.theme().drag_border.opacity(0.32)
            } else {
                gpui::Hsla::transparent_black()
            };
            // Keep a crisp 1px seam divider between flush panels when panel_gap == 0.
            let core_bg = if state.is_active() {
                cx.theme().drag_border
            } else if zero_gap {
                cx.theme().border
            } else {
                gpui::Hsla::transparent_black()
            };
            let rest_thickness = if state.is_active() || !zero_gap {
                HANDLE_SIZE
            } else {
                px(1.0)
            };

            let hover_color = cx.theme().drag_border;
            let mut el = div()
                .id(self.id.clone())
                .occlude()
                .absolute()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .group("handle")
                .bg(band_bg)
                .group_hover("handle", |this| this.bg(hover_color.opacity(0.32)))
                .when_some(self.on_drag.clone(), |this, on_drag| {
                    this.on_drag(
                        self.drag_value.clone().unwrap(),
                        move |_, position, window, cx| on_drag(&position, window, cx),
                    )
                })
                .map(|this| match self.placement {
                    Some(DockPlacement::Left) => {
                        this.cursor_col_resize()
                            .top_0()
                            .right(-EDGE_OVERLAP)
                            .h_full()
                            .w(hit_thickness)
                    }
                    Some(DockPlacement::Right) => {
                        this.cursor_col_resize()
                            .top_0()
                            .left(leading_offset)
                            .h_full()
                            .w(hit_thickness)
                    }
                    Some(DockPlacement::Bottom) => {
                        this.cursor_row_resize()
                            .top(leading_offset)
                            .left_0()
                            .w_full()
                            .h(hit_thickness)
                    }
                    _ => this
                        .when(axis.is_horizontal(), |this| {
                            this.cursor_col_resize()
                                .top_0()
                                .left(leading_offset)
                                .h_full()
                                .w(hit_thickness)
                        })
                        .when(axis.is_vertical(), |this| {
                            this.cursor_row_resize()
                                .top(leading_offset)
                                .left_0()
                                .w_full()
                                .h(hit_thickness)
                        }),
                })
                .child(
                    div()
                        .bg(core_bg)
                        .when(axis.is_horizontal(), |this| {
                            this.h_full()
                                .w(rest_thickness)
                                .group_hover("handle", |this| this.w(HANDLE_SIZE).bg(hover_color))
                        })
                        .when(axis.is_vertical(), |this| {
                            this.w_full()
                                .h(rest_thickness)
                                .group_hover("handle", |this| this.h(HANDLE_SIZE).bg(hover_color))
                        }),
                )
                .into_any_element();

            let layout_id = el.request_layout(window, cx);

            ((layout_id, el), state)
        })
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        request_layout.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        _: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        request_layout.paint(window, cx);

        window.with_element_state(id.unwrap(), |state: Option<ResizeHandleState>, window| {
            let state = state.unwrap_or_default();

            window.on_mouse_event({
                let state = state.clone();
                move |ev: &MouseDownEvent, phase, window, _| {
                    if bounds.contains(&ev.position) && phase.bubble() {
                        state.set_active(true);
                        window.refresh();
                    }
                }
            });

            window.on_mouse_event({
                let state = state.clone();
                move |_: &MouseUpEvent, _, window, _| {
                    if state.is_active() {
                        state.set_active(false);
                        window.refresh();
                    }
                }
            });

            ((), state)
        });
    }
}
