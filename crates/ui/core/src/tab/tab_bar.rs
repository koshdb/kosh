use gpui::{
    AnyElement, App, Corner, Div, Edges, ElementId, InteractiveElement, IntoElement, ParentElement,
    Pixels, RenderOnce, ScrollHandle, Stateful, StatefulInteractiveElement as _, StyleRefinement,
    Styled, Window, canvas, div, prelude::FluentBuilder as _, px,
};
use smallvec::SmallVec;
use std::cell::Cell;
use std::rc::Rc;

use super::tab_surface::{self, ActiveTabSurfaceState, SharedSurfaceState};
use super::{Tab, TabVariant};
use crate::button::{Button, ButtonVariants as _};
use crate::menu::{DropdownMenu as _, PopupMenuItem};
use crate::{ActiveTheme, IconName, Selectable, Sizable, Size, StyledExt, h_flex};

/// A TabBar element that contains multiple [`Tab`] items.
#[derive(IntoElement)]
pub struct TabBar {
    base: Stateful<Div>,
    style: StyleRefinement,
    scroll_handle: Option<ScrollHandle>,
    prefix: Option<AnyElement>,
    suffix: Option<AnyElement>,
    children: SmallVec<[Tab; 2]>,
    last_empty_space: AnyElement,
    selected_index: Option<usize>,
    variant: TabVariant,
    size: Size,
    menu: bool,
    on_click: Option<Rc<dyn Fn(&usize, &mut Window, &mut App) + 'static>>,
    /// Special for internal TabPanel to remove the top border.
    tab_item_top_offset: Pixels,
}

impl TabBar {
    /// Create a new TabBar.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            base: div().id(id),
            style: StyleRefinement::default(),
            children: SmallVec::new(),
            scroll_handle: None,
            prefix: None,
            suffix: None,
            variant: TabVariant::default(),
            size: Size::default(),
            last_empty_space: div().w_3().into_any_element(),
            selected_index: None,
            on_click: None,
            menu: false,
            tab_item_top_offset: px(0.),
        }
    }

    /// Set the Tab variant, all children will inherit the variant.
    pub fn with_variant(mut self, variant: TabVariant) -> Self {
        self.variant = variant;
        self
    }

    /// Set the Tab variant to Pill, all children will inherit the variant.
    pub fn pill(mut self) -> Self {
        self.variant = TabVariant::Pill;
        self
    }

    /// Set the Tab variant to Outline, all children will inherit the variant.
    pub fn outline(mut self) -> Self {
        self.variant = TabVariant::Outline;
        self
    }

    /// Set the Tab variant to Segmented, all children will inherit the variant.
    pub fn segmented(mut self) -> Self {
        self.variant = TabVariant::Segmented;
        self
    }

    /// Set the Tab variant to Underline, all children will inherit the variant.
    pub fn underline(mut self) -> Self {
        self.variant = TabVariant::Underline;
        self
    }

    /// Set whether to show the menu button when tabs overflow, default is false.
    pub fn menu(mut self, menu: bool) -> Self {
        self.menu = menu;
        self
    }

    /// Track the scroll of the TabBar.
    pub fn track_scroll(mut self, scroll_handle: &ScrollHandle) -> Self {
        self.scroll_handle = Some(scroll_handle.clone());
        self
    }

    /// Set the prefix element of the TabBar
    pub fn prefix(mut self, prefix: impl IntoElement) -> Self {
        self.prefix = Some(prefix.into_any_element());
        self
    }

    /// Set the suffix element of the TabBar
    pub fn suffix(mut self, suffix: impl IntoElement) -> Self {
        self.suffix = Some(suffix.into_any_element());
        self
    }

    /// Add children of the TabBar, all children will inherit the variant.
    pub fn children(mut self, children: impl IntoIterator<Item = impl Into<Tab>>) -> Self {
        self.children.extend(children.into_iter().map(Into::into));
        self
    }

    /// Add child of the TabBar, tab will inherit the variant.
    pub fn child(mut self, child: impl Into<Tab>) -> Self {
        self.children.push(child.into());
        self
    }

    /// Set the selected index of the TabBar.
    pub fn selected_index(mut self, index: usize) -> Self {
        self.selected_index = Some(index);
        self
    }

    /// Set the last empty space element of the TabBar.
    pub fn last_empty_space(mut self, last_empty_space: impl IntoElement) -> Self {
        self.last_empty_space = last_empty_space.into_any_element();
        self
    }

    /// Set the on_click callback of the TabBar, the first parameter is the index of the clicked tab.
    ///
    /// When this is set, the children's on_click will be ignored.
    pub fn on_click<F>(mut self, on_click: F) -> Self
    where
        F: Fn(&usize, &mut Window, &mut App) + 'static,
    {
        self.on_click = Some(Rc::new(on_click));
        self
    }

    pub(crate) fn tab_item_top_offset(mut self, offset: impl Into<Pixels>) -> Self {
        self.tab_item_top_offset = offset.into();
        self
    }
}

impl Styled for TabBar {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Sizable for TabBar {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for TabBar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let default_gap = match self.size {
            Size::Small | Size::XSmall => px(8.),
            Size::Large => px(16.),
            _ => px(12.),
        };
        let (bg, paddings, gap) = match self.variant {
            TabVariant::Tab => {
                let padding = Edges::all(px(0.));
                (cx.theme().tab_bar, padding, px(0.))
            }
            TabVariant::Outline => {
                let padding = Edges::all(px(0.));
                (cx.theme().transparent, padding, default_gap)
            }
            TabVariant::Pill => {
                let padding = Edges::all(px(0.));
                (cx.theme().transparent, padding, px(4.))
            }
            TabVariant::Segmented => {
                let padding_x = match self.size {
                    Size::XSmall => px(2.),
                    Size::Small => px(2.),
                    Size::Large => px(6.),
                    _ => px(5.),
                };
                let padding = Edges {
                    left: padding_x,
                    right: padding_x,
                    ..Default::default()
                };

                (cx.theme().tab_bar_segmented, padding, px(2.))
            }
            TabVariant::Underline => {
                // This gap is same as the tab inner_paddings
                let gap = match self.size {
                    Size::XSmall => px(10.),
                    Size::Small => px(12.),
                    Size::Large => px(20.),
                    _ => px(16.),
                };

                (cx.theme().transparent, Edges::all(px(0.)), gap)
            }
        };

        let mut item_labels = Vec::new();
        let selected_index = self.selected_index;
        let on_click = self.on_click.clone();
        let is_flared_bar = self.variant == TabVariant::Tab;
        let bar_height = self.variant.height(self.size);
        let bar_r = cx.theme().panel_radius.max(px(0.));
        let flare_r = px(tab_surface::compute_flare_radius(
            f32::from(cx.theme().radius),
            f32::from(bar_height),
        ));
        let tabs: Vec<(bool, Tab)> = self
            .children
            .into_iter()
            .enumerate()
            .map(|(ix, child)| {
                let is_sel = selected_index.map_or(child.selected, |s| s == ix);
                (is_sel, child)
            })
            .collect();
        let tab_count = tabs.len();
        let selected_flags: Vec<bool> = tabs.iter().map(|(sel, _)| *sel).collect();
        let has_prefix = self.prefix.is_some();
        let has_menu = self.menu;
        let has_suffix = self.suffix.is_some();
        let border_col = cx.theme().border;
        let theme_radius = cx.theme().radius;
        let panel_radius = cx.theme().panel_radius;
        let panel_gap = cx.theme().panel_gap;
        let tab_active_col = cx.theme().tab_active;
        let has_trailing_space = is_flared_bar || has_suffix || has_menu;
        let surface_state: Option<SharedSurfaceState> = if is_flared_bar {
            Some(Rc::new(Cell::new(ActiveTabSurfaceState::default())))
        } else {
            None
        };
        let wheel_scroll_handle = self.scroll_handle.clone();
        let tabs_scroll = h_flex()
            .id("tabs")
            .flex_1()
            .min_w_0()
            .when(is_flared_bar, |d| {
                d.h_full()
                    .items_end()
                    .when(has_prefix && flare_r > px(0.5), |d| d.pl(flare_r))
            })
            .overflow_x_scroll()
            .when_some(self.scroll_handle, |this, scroll_handle| {
                this.track_scroll(&scroll_handle)
            })
            .when_some(wheel_scroll_handle, |this, sh| {
                this.on_scroll_wheel(move |ev: &gpui::ScrollWheelEvent, window, cx| {
                    let delta = match ev.delta {
                        gpui::ScrollDelta::Pixels(p) => {
                            if f32::from(p.x).abs() > f32::from(p.y).abs() {
                                f32::from(p.x)
                            } else {
                                f32::from(p.y)
                            }
                        }
                        gpui::ScrollDelta::Lines(l) => {
                            (if l.x.abs() > l.y.abs() { l.x } else { l.y }) * 32.0
                        }
                    };
                    if delta.abs() > 0.01 {
                        let mut cur = sh.offset();
                        let min_x = -f32::from(sh.max_offset().width).max(0.0);
                        if min_x < -0.5 {
                            cur.x = px((f32::from(cur.x) + delta).clamp(min_x, 0.0));
                            sh.set_offset(cur);
                            window.refresh();
                            cx.stop_propagation();
                        }
                    }
                })
            })
            .gap(gap)
            .children(tabs.into_iter().enumerate().map(|(ix, (is_sel, child))| {
                item_labels.push((child.label.clone(), child.disabled));
                let prev_sel = ix > 0 && selected_flags[ix - 1];
                let next_sel = ix + 1 < tab_count && selected_flags[ix + 1];
                let show_pipe = is_flared_bar && !is_sel && ix + 1 < tab_count && !next_sel;
                let tab_el = child
                    .id(ix)
                    .mt(self.tab_item_top_offset)
                    .with_variant(self.variant)
                    .with_size(self.size)
                    .first_tab(ix == 0 && !has_prefix)
                    .prev_selected(prev_sel)
                    .next_selected(next_sel)
                    .show_separator_pipe(show_pipe)
                    .when_some(surface_state.clone(), |this, state| this.surface_state(state))
                    .when_some(selected_index, |this, selected_ix| {
                        this.selected(selected_ix == ix)
                    })
                    .when_some(self.on_click.clone(), move |this, on_click| {
                        this.on_click(move |_, window, cx| on_click(&ix, window, cx))
                    });
                tab_el.into_any_element()
            }))
            .when(has_trailing_space, |this| {
                this.child(
                    div()
                        .relative()
                        .h_full()
                        .flex_1()
                        .when(is_flared_bar && flare_r > px(0.5), |d| d.min_w(flare_r))
                        .child(self.last_empty_space),
                )
            });

        self.base
            .group("tab-bar")
            .relative()
            .flex()
            .when(is_flared_bar, |this| {
                this.h(bar_height)
                    .items_end()
                    .rounded_tl(bar_r)
                    .rounded_tr(bar_r)
            })
            .when(!is_flared_bar, |this| this.items_center().bg(bg))
            .text_color(cx.theme().tab_foreground)
            .when(self.variant == TabVariant::Underline, |this| {
                this.child(
                    div()
                        .id("border-b")
                        .absolute()
                        .left_0()
                        .bottom_0()
                        .size_full()
                        .border_b_1()
                        .border_color(cx.theme().border),
                )
            })
            .when(
                self.variant == TabVariant::Pill || self.variant == TabVariant::Segmented,
                |this| this.rounded(cx.theme().radius),
            )
            .paddings(paddings)
            .refine_style(&self.style)
            .when_some(self.prefix, |this, prefix| {
                if is_flared_bar {
                    this.child(
                        div()
                            .h_full()
                            .flex()
                            .items_center()
                            .bg(bg)
                            .rounded_tl(bar_r)
                            .border_b_1()
                            .border_color(border_col)
                            .child(prefix),
                    )
                } else {
                    this.child(prefix)
                }
            })
            .map(|this| {
                if let Some(paint_state) = surface_state {
                    let prepaint_state = paint_state.clone();
                    let round_bar_tl = !has_prefix;
                    let round_bar_tr = !has_menu && !has_suffix;
                    this.child(
                        div()
                            .relative()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_hidden()
                            .child(
                                canvas(
                                    move |bounds, _, _| {
                                        let mut current = prepaint_state.get();
                                        current.viewport = Some(bounds);
                                        prepaint_state.set(current);
                                    },
                                    move |bounds, _, window, _| {
                                        tab_surface::paint_tab_bar_surface(
                                            bounds,
                                            paint_state.get(),
                                            round_bar_tl,
                                            round_bar_tr,
                                            bg,
                                            tab_active_col,
                                            border_col,
                                            theme_radius,
                                            panel_radius,
                                            panel_gap,
                                            window,
                                        );
                                    },
                                )
                                .absolute()
                                .size_full(),
                            )
                            .child(tabs_scroll),
                    )
                } else {
                    this.child(tabs_scroll)
                }
            })
            .when(self.menu, |this| {
                this.child(
                    div()
                        .h_full()
                        .flex()
                        .items_center()
                        .when(is_flared_bar, |d| {
                            d.bg(bg)
                                .when(!has_suffix, |d| d.rounded_tr(bar_r))
                                .border_b_1()
                                .border_color(cx.theme().border)
                        })
                        .child(
                            Button::new("more")
                                .xsmall()
                                .ghost()
                                .icon(IconName::ChevronDown)
                                .dropdown_menu(move |mut this, _, _| {
                                    this = this.scrollable(true);
                                    for (ix, (label, disabled)) in item_labels.iter().enumerate() {
                                        this = this.item(
                                            PopupMenuItem::new(label.clone().unwrap_or_default())
                                                .checked(selected_index == Some(ix))
                                                .disabled(*disabled)
                                                .when_some(on_click.clone(), |this, on_click| {
                                                    this.on_click(move |_, window, cx| {
                                                        on_click(&ix, window, cx)
                                                    })
                                                }),
                                        )
                                    }

                                    this
                                })
                                .anchor(Corner::TopRight),
                        ),
                )
            })
            .when_some(self.suffix, |this, suffix| {
                if is_flared_bar {
                    this.child(
                        div()
                            .h_full()
                            .flex()
                            .items_center()
                            .bg(bg)
                            .rounded_tr(bar_r)
                            .border_b_1()
                            .border_color(border_col)
                            .child(suffix),
                    )
                } else {
                    this.child(suffix)
                }
            })
    }
}
