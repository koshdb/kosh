use gpui::{
    AppContext, Context, Corner, Entity,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement as _, Pixels, Point,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, anchored,
    deferred, div, prelude::FluentBuilder as _, px, rems,
};
use uuid::Uuid;
use extension_runtime::{
    KoshThemeSpec, GridTextAlign, GridTypeStyles,
    SHORTCUT_DESCRIPTORS, ShortcutCategory,
};
use ui_components::{
    ActiveTheme as _, FocusableExt as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    command_palette::fuzzy_match_score,
    dock::FocusedPanelRegion,
    h_flex,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
    switch::Switch,
    tooltip::Tooltip,
    v_flex,
};

use crate::theme_and_preferences_bridge::{
    DataTypeCategory, GRID_COLOR_PRESETS, ResolvedKoshTheme,
    adaptive_control_size, adaptive_input_size, apply_theme_and_prefs, column_type_visual,
    hex_hsla, r_lg, r_pill, r_xs, resolve_grid_color, style_for_category,
    style_for_category_mut,
};


use super::persistence_helpers::*;
use super::state::*;

use super::KoshWorkspace;

impl KoshWorkspace {
    pub(super) fn apply_preferences(&mut self, cx: &mut Context<Self>) {
        let spec = self.extensions.theme_by_id(&self.prefs.active_theme_id);
        apply_theme_and_prefs(&spec, &self.prefs, cx);
        self.theme = ResolvedKoshTheme::from_spec_with_opacity(spec, self.prefs.background_opacity);
        self.sync_grid_prefs(cx);
        let _ = self.extensions.save_preferences(&self.prefs);
        cx.notify();
    }

    pub(super) fn preview_theme_creator_live(&mut self, cx: &mut Context<Self>) {
        let base = self.extensions.theme_by_id(&self.prefs.active_theme_id);
        let spec = self.theme_creator.to_spec(&base, cx);
        apply_theme_and_prefs(&spec, &self.prefs, cx);
        self.theme = ResolvedKoshTheme::from_spec_with_opacity(spec, self.prefs.background_opacity);
        self.sync_grid_prefs(cx);
        cx.notify();
    }

    pub(super) fn save_theme_creator_pack(&mut self, cx: &mut Context<Self>) {
        let base = self.extensions.theme_by_id(&self.prefs.active_theme_id);
        let spec = self.theme_creator.to_spec(&base, cx);
        match self.extensions.save_custom_theme(&spec) {
            Ok(dir) => {
                self.prefs.active_theme_id = spec.id.clone();
                self.apply_preferences(cx);
                self.status_notice = format!("Saved custom theme to {}", dir.display());
            }
            Err(err) => {
                self.status_notice = format!("Theme save failed: {err:#}");
            }
        }
        cx.notify();
    }

    pub(super) fn sync_grid_prefs(&mut self, cx: &mut Context<Self>) {
        let metrics = Self::grid_metrics_from(&self.theme, &self.prefs);
        for tab in &self.tabs {
            if let Some(grid) = &tab.grid {
                let m = metrics.clone();
                grid.update(cx, |g, cx| {
                    g.set_theme_and_metrics(m, cx);
                });
            }
        }
    }

    pub(super) fn record_history_entry(&mut self, entry: HistoryEntry) {
        let limit = self.prefs.max_history_entries.clamp(1, 5000);
        self.history.insert(0, entry);
        self.history.truncate(limit);
        save_history(self.extensions.config_dir(), &self.history, limit);
    }

    pub(super) fn select_theme(&mut self, theme_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.active_theme_id = theme_id.to_string();
        let spec = self.extensions.theme_by_id(theme_id);
        self.theme_creator.load_from_spec(&spec, window, cx);
        self.apply_preferences(cx);
    }

    pub(super) fn select_ui_font(&mut self, font_name: &str, cx: &mut Context<Self>) {
        ui_assets::Assets::ensure_font_family_registered(font_name, cx);
        self.prefs.ui_font_family = font_name.to_string();
        self.prefs.fonts_customized = true;
        self.apply_preferences(cx);
    }

    pub(super) fn select_mono_font(&mut self, font_name: &str, cx: &mut Context<Self>) {
        ui_assets::Assets::ensure_font_family_registered(font_name, cx);
        self.prefs.mono_font_family = font_name.to_string();
        self.prefs.fonts_customized = true;
        self.apply_preferences(cx);
    }

    pub(super) fn ensure_all_fonts_registered(&mut self, cx: &mut Context<Self>) {
        if self.fonts_preloaded {
            return;
        }
        self.fonts_preloaded = true;
        for f in &self.available_fonts {
            ui_assets::Assets::ensure_font_family_registered(f, cx);
        }
    }

    fn is_tree_node_open(&self, node_id: &'static str, force_open: bool) -> bool {
        force_open || self.expanded_settings_branches.contains(node_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn wrap_tree_node(
        &self,
        node_id: &'static str,
        depth: usize,
        layer_badge: &'static str,
        title: &'static str,
        subtitle: &'static str,
        is_open: bool,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
        body: Option<gpui::Div>,
    ) -> gpui::AnyElement {
        let indent = px((depth as f32) * 12.0);
        let fh = window
            .use_keyed_state(
                SharedString::from(format!("fh-tree-{node_id}")),
                cx,
                |_, cx| cx.focus_handle().tab_stop(true),
            )
            .read(cx)
            .clone();
        let focused = fh.is_focused(window);
        let fh_click = fh.clone();

        let header = h_flex()
            .id(SharedString::from(format!("tree-hdr-{node_id}")))
            .track_focus(&fh)
            .w_full()
            .px_2p5()
            .py_1p5()
            .gap_1p5()
            .items_center()
            .justify_between()
            .cursor_pointer()
            .bg(if depth == 0 {
                theme.bg_header.opacity(0.55)
            } else {
                theme.bg_surface.opacity(0.35)
            })
            .border_b_1()
            .border_color(theme.border.opacity(0.55))
            .hover(|s| s.bg(theme.bg_elevated))
            .focus_ring(focused, px(0.), window, cx)
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    if !this.expanded_settings_branches.insert(node_id.to_string()) {
                        this.expanded_settings_branches.remove(node_id);
                    }
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&fh_click);
                if !this.expanded_settings_branches.insert(node_id.to_string()) {
                    this.expanded_settings_branches.remove(node_id);
                }
                cx.notify();
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .items_center()
                    .child(
                        Icon::new(if is_open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(px(12.5))
                        .text_color(theme.text_secondary),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px_1()
                            .py_0p5()
                            .rounded(r_xs(cx))
                            .bg(if depth == 0 {
                                theme.accent_muted
                            } else {
                                theme.bg_elevated
                            })
                            .text_size(rems(0.68))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(if depth == 0 {
                                theme.accent
                            } else {
                                theme.text_muted
                            })
                            .child(layer_badge),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(rems(0.72))
                                    .text_color(theme.text_muted)
                                    .truncate()
                                    .child(subtitle),
                            ),
                    ),
            );

        let mut container = v_flex()
            .w_full()
            .when(depth > 0, |col| {
                col.pl(indent)
                    .border_l_1()
                    .border_color(theme.border.opacity(0.65))
            })
            .child(header);
        if let Some(b) = body {
            container = container.child(b);
        }
        container.into_any_element()
    }

    fn render_root_settings_node(
        &self,
        force_open: bool,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let is_open = self.is_tree_node_open("layer:root", force_open);
        let body = if is_open {
            let btn_sz = adaptive_control_size(&self.prefs);
            let layout_presets = h_flex().flex_wrap().gap_1().children(
                [
                    ("datagrip-studio", "DataGrip Studio"),
                    ("vscode-minimal", "VS Code Minimal"),
                    ("side-by-side", "Side-by-Side"),
                    ("dba-split", "DBA Focus"),
                ]
                .into_iter()
                .map(|(id, label)| {
                    let active = self.prefs.layout_preset == id;
                    let pid = id.to_string();
                    let btn = Button::new(SharedString::from(format!("lay-pick-{id}")))
                        .compact()
                        .with_size(btn_sz)
                        .label(label);
                    (if active { btn.primary() } else { btn.outline() }).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.switch_layout_preset(&pid, window, cx)
                        }),
                    )
                }),
            );
            let shelf_positions = v_flex()
                .gap_1()
                .pt_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child("Tab Icon Shelf Position"),
                )
                .child(
                    h_flex().flex_wrap().gap_1().children(
                        [
                            ("auto", "Auto (Minimized)"),
                            ("left", "Left"),
                            ("top", "Top"),
                            ("bottom", "Bottom"),
                            ("right", "Right"),
                            ("hidden", "Hidden"),
                        ]
                        .into_iter()
                        .map(|(pos, lbl)| {
                            let active = self.prefs.tab_shelf_position == pos;
                            let pos_s = pos.to_string();
                            let b = Button::new(SharedString::from(format!("shelf-pos-{pos}")))
                                .compact()
                                .with_size(btn_sz)
                                .label(lbl);
                            (if active { b.primary() } else { b.outline() }).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.prefs.tab_shelf_position = pos_s.clone();
                                    this.apply_preferences(cx);
                                }),
                            )
                        }),
                    ),
                );
            let shelf_console_row = self.toggle_setting_row(
                "sw-shelf-console-tabs",
                "Show Open SQL Tabs in Icon Shelf",
                "Include all open console tabs in the shelf (off = minimized tabs only)",
                self.prefs.shelf_include_console_tabs,
                theme,
                cx.listener(|this, checked, _, cx| {
                    this.prefs.shelf_include_console_tabs = *checked;
                    this.apply_preferences(cx);
                }),
            );
            let single_header_row = v_flex()
                .gap_1()
                .pt_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child("Single-Tab Panel Header"),
                )
                .child(
                    div()
                        .text_size(rems(0.74))
                        .text_color(theme.text_muted)
                        .child("Hide bulky 32px top bar on single-tab panels while preserving top-edge drag & minimize"),
                )
                .child(
                    h_flex().flex_wrap().gap_1().children(
                        [
                            ("slim", "Slim Grip (8px)"),
                            ("compact", "Compact (22px)"),
                            ("always", "Full Header"),
                        ]
                        .into_iter()
                        .map(|(mode, lbl)| {
                            let active = self.prefs.single_tab_header_mode == mode;
                            let ms = mode.to_string();
                            let b = Button::new(SharedString::from(format!("hdr-mode-{mode}")))
                                .compact()
                                .with_size(btn_sz)
                                .label(lbl);
                            (if active { b.primary() } else { b.outline() }).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.prefs.single_tab_header_mode = ms.clone();
                                    this.apply_preferences(cx);
                                }),
                            )
                        }),
                    ),
                );
            let toolbar_styles = v_flex()
                .gap_1()
                .pt_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child("Toolbar Display Style"),
                )
                .child(
                    h_flex().flex_wrap().gap_1().children(
                        [
                            ("icons", "Icons + Hover Tips"),
                            ("compact", "Compact Labels"),
                            ("full", "Full Labels"),
                        ]
                        .into_iter()
                        .map(|(m, lbl)| {
                            let active = self.prefs.toolbar_label_mode == m;
                            let ms = m.to_string();
                            let b = Button::new(SharedString::from(format!("tbl-mode-{m}")))
                                .compact()
                                .with_size(btn_sz)
                                .label(lbl);
                            (if active { b.primary() } else { b.outline() }).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.prefs.toolbar_label_mode = ms.clone();
                                    this.apply_preferences(cx);
                                }),
                            )
                        }),
                    ),
                );
            let density_row = v_flex()
                .gap_1()
                .pt_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child("Control & Button Size"),
                )
                .child(
                    h_flex().flex_wrap().gap_1().children(
                        [
                            (0.85_f32, "Compact", "ctrl-compact"),
                            (1.0_f32, "Standard", "ctrl-standard"),
                            (1.22_f32, "Comfortable", "ctrl-comfortable"),
                        ]
                        .into_iter()
                        .map(|(density, label, id)| {
                            let active = (self.prefs.ui_density - density).abs() < 0.06;
                            let btn = Button::new(id)
                                .compact()
                                .with_size(btn_sz)
                                .label(label);
                            (if active { btn.primary() } else { btn.outline() }).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.prefs.ui_density = density;
                                    this.apply_preferences(cx);
                                }),
                            )
                        }),
                    ),
                );
            let default_view_row = v_flex()
                .gap_1()
                .pt_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child("Default Result View"),
                )
                .child(
                    h_flex().flex_wrap().gap_1().children(
                        [
                            ("table", false, "Grid Table"),
                            ("table", true, "Transposed"),
                            ("json", false, "JSON"),
                            ("text", false, "Text"),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(i, (vm, tr, lbl))| {
                            let active = self.prefs.default_grid_view_mode == vm
                                && self.prefs.default_grid_transposed == tr;
                            let vms = vm.to_string();
                            let b = Button::new(SharedString::from(format!("def-vm-{i}")))
                                .compact()
                                .with_size(btn_sz)
                                .label(lbl);
                            (if active { b.primary() } else { b.outline() }).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.prefs.default_grid_view_mode = vms.clone();
                                    this.prefs.default_grid_transposed = tr;
                                    this.apply_preferences(cx);
                                }),
                            )
                        }),
                    ),
                );
            let where_bar_row = self.toggle_setting_row(
                "sw-where-bar",
                "Show Top WHERE Clause Bar",
                "Display DB table filter SQL WHERE bar cleanly above results",
                self.prefs.show_where_bar,
                theme,
                cx.listener(|this, checked, _, cx| {
                    this.prefs.show_where_bar = *checked;
                    this.apply_preferences(cx);
                }),
            );
            let card_body = v_flex()
                .w_full()
                .gap_2()
                .child(layout_presets)
                .child(shelf_positions)
                .child(shelf_console_row)
                .child(single_header_row)
                .child(toolbar_styles)
                .child(density_row)
                .child(default_view_row)
                .child(where_bar_row);
            Some(
                v_flex().w_full().min_w_0().gap_0().child(self.setting_card(
                    "Workspace Layout & Tab Shelf",
                    "Arrange panels cleanly and choose where open/minimized tabs icon dock sits.",
                    theme,
                    cx,
                    move |card| card.child(card_body),
                )),
            )
        } else {
            None
        };
        self.wrap_tree_node(
            "layer:root",
            0,
            "L0 ROOT",
            "Essential Quick Setup",
            "Theme, workspace layout, tab shelf dock, toolbar labels, density & default grid mode",
            is_open,
            theme,
            window,
            cx,
            body,
        )
    }

    fn render_workspace_settings_branch(
        &self,
        force_open: bool,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let branch_open = self.is_tree_node_open("branch:workspace", force_open);
        let branch_body = if branch_open {
            let btn_sz = adaptive_control_size(&self.prefs);

            let surfaces_open = self.is_tree_node_open("leaf:surfaces", force_open);
            let surfaces_body = if surfaces_open {
                let corner_row = self.slider_row(
                    "Corner Rounding",
                    "Radius for buttons, inputs, tabs, and docked cards (0 px = square)",
                    format!("{:.0} px", self.prefs.border_radius),
                    &self.radius_slider,
                    theme,
                    cx,
                );
                let gap_row = self.slider_row(
                    "Panel Gap",
                    "Spacing gutter separating docked panels",
                    format!("{:.0} px", self.prefs.panel_gap),
                    &self.panel_gap_slider,
                    theme,
                    cx,
                );
                let backdrop_btns = h_flex().flex_wrap().gap_1().pt_0p5().children(
                    [
                        ("opaque", "Opaque"),
                        ("transparent", "Transparent + Blur"),
                        ("vibrant", "macOS Vibrancy"),
                    ]
                    .into_iter()
                    .map(|(mode, label)| {
                        let active = self.prefs.window_backdrop == mode;
                        let mode_s = mode.to_string();
                        let btn = Button::new(SharedString::from(format!("bd-mode-{mode}")))
                            .compact()
                            .with_size(btn_sz)
                            .label(label);
                        (if active { btn.primary() } else { btn.outline() }).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.prefs.window_backdrop = mode_s.clone();
                                if mode_s == "opaque" {
                                    this.prefs.background_opacity = 1.0;
                                    this.prefs.window_blur_radius = 0.0;
                                    this.opacity_slider
                                        .update(cx, |s, cx| s.set_value(1.0, window, cx));
                                    this.blur_slider
                                        .update(cx, |s, cx| s.set_value(0.0, window, cx));
                                } else {
                                    if this.prefs.background_opacity > 0.96 {
                                        this.prefs.background_opacity = 0.78;
                                        this.opacity_slider
                                            .update(cx, |s, cx| s.set_value(0.78, window, cx));
                                    }
                                    if this.prefs.window_blur_radius < 1.0 {
                                        this.prefs.window_blur_radius = 28.0;
                                        this.blur_slider
                                            .update(cx, |s, cx| s.set_value(28.0, window, cx));
                                    }
                                }
                                this.needs_backdrop_sync = true;
                                this.apply_preferences(cx);
                            }),
                        )
                    }),
                );
                let opacity_row = self.slider_row(
                    "Window Opacity",
                    "Panel surface opacity (100% = opaque)",
                    format!("{:.0}%", self.prefs.background_opacity * 100.0),
                    &self.opacity_slider,
                    theme,
                    cx,
                );
                let blur_row = self.slider_row(
                    "Backdrop Blur",
                    "OS compositor blur intensity behind translucent windows",
                    format!("{:.0} px", self.prefs.window_blur_radius),
                    &self.blur_slider,
                    theme,
                    cx,
                );
                let card_body = v_flex()
                    .w_full()
                    .gap_2()
                    .child(corner_row)
                    .child(gap_row)
                    .child(backdrop_btns)
                    .child(opacity_row)
                    .child(blur_row);
                Some(
                    v_flex().w_full().min_w_0().gap_0().child(self.setting_card(
                        "Surfaces & Geometry",
                        "Configure window opacity, blur radius, panel gap, and corners.",
                        theme,
                        cx,
                        move |card| card.child(card_body),
                    )),
                )
            } else {
                None
            };
            let surfaces_node = self.wrap_tree_node(
                "leaf:surfaces",
                1,
                "L2 SURFACES",
                "Corners, Gaps, Opacity & Backdrop",
                "Corner rounding, panel spacing, translucent frost and OS vibrancy",
                surfaces_open,
                theme,
                window,
                cx,
                surfaces_body,
            );

            let focus_open = self.is_tree_node_open("leaf:focus", force_open);
            let focus_body = if focus_open {
                let ring_row = self.slider_row(
                    "Focus Ring Width",
                    "Top-layer active outline width",
                    format!("{:.1} px", self.prefs.focus_border_width),
                    &self.focus_width_slider,
                    theme,
                    cx,
                );
                let focus_toggle = self.toggle_setting_row(
                    "sw-focus-ind",
                    "Active Panel & Tab Focus Indicator",
                    "Draw unobstructed outline around focused panel",
                    self.prefs.show_focus_indicator,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.show_focus_indicator = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let cursor_toggle = self.toggle_setting_row(
                    "sw-blink-cursor",
                    "Blink text cursor",
                    "A steady cursor uses less CPU while the editor is idle.",
                    self.prefs.blink_cursor,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.blink_cursor = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let explorer_toggle = self.toggle_setting_row(
                    "sw-explorer-detailed",
                    "Complete Details Explorer Tree",
                    "Show full Catalog -> Schema -> Tables -> Columns hierarchy",
                    self.prefs.explorer_detailed,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.explorer_detailed = *checked;
                        if this.prefs.explorer_detailed {
                            let ids: Vec<Uuid> = this.profiles.iter().map(|p| p.id).collect();
                            for cid in ids {
                                if this.expanded_nodes.contains(&format!("conn:{cid}")) {
                                    this.expand_default_detailed_nodes(cid);
                                }
                            }
                        }
                        this.apply_preferences(cx);
                    }),
                );
                let link_active_toggle = self.toggle_setting_row(
                    "sw-link-active-only",
                    "Active-Only Panel Linking",
                    "Only sync Explorer, Inspector & DDL when that dock tab is open and visible",
                    self.prefs.link_active_panels_only,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.link_active_panels_only = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let link_explorer_toggle = self.toggle_setting_row(
                    "sw-link-explorer",
                    "Sync Explorer on Tab Switch",
                    "Reveal current table & connection in Explorer when Explorer is active",
                    self.prefs.link_explorer_to_active_tab,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.link_explorer_to_active_tab = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let auto_insp_toggle = self.toggle_setting_row(
                    "sw-auto-inspector",
                    "Auto-Focus Inspector on Cell Click",
                    "Bring Inspector tab forward automatically whenever any grid cell is selected",
                    self.prefs.auto_reveal_inspector_on_click,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.auto_reveal_inspector_on_click = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let auto_grid_toggle = self.toggle_setting_row(
                    "sw-auto-grid-run",
                    "Auto-Reveal Data Grid on Query Run",
                    "Focus open Data Grid panel after executing SQL or opening a table",
                    self.prefs.auto_reveal_grid_on_run,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.auto_reveal_grid_on_run = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let card_body = v_flex()
                    .w_full()
                    .gap_2()
                    .child(ring_row)
                    .child(focus_toggle)
                    .child(cursor_toggle)
                    .child(explorer_toggle)
                    .child(link_active_toggle)
                    .child(link_explorer_toggle)
                    .child(auto_insp_toggle)
                    .child(auto_grid_toggle);
                Some(
                    v_flex().w_full().min_w_0().gap_0().child(self.setting_card(
                        "Focus & Explorer",
                        "Top-layer focus ring and schema object hierarchy.",
                        theme,
                        cx,
                        move |card| card.child(card_body),
                    )),
                )
            } else {
                None
            };
            let focus_node = self.wrap_tree_node(
                "leaf:focus",
                1,
                "L2 FOCUS",
                "Focus, Cursor & Explorer",
                "Focus outline, cursor blinking and explorer detail",
                focus_open,
                theme,
                window,
                cx,
                focus_body,
            );

            let limits_open = self.is_tree_node_open("leaf:limits", force_open);
            let limits_body = if limits_open {
                let timeout_row = self.slider_row(
                    "Query Timeout",
                    "Cancel slow queries automatically after this duration",
                    format!("{} s", self.prefs.query_timeout_secs),
                    &self.timeout_slider,
                    theme,
                    cx,
                );
                let hist_row = self.slider_row(
                    "History Retain Limit",
                    "Maximum recent queries kept for instant search",
                    format!("{} queries", self.prefs.max_history_entries),
                    &self.history_limit_slider,
                    theme,
                    cx,
                );
                let confirm_destructive_toggle = self.toggle_setting_row(
                    "sw-confirm-destructive",
                    "Confirm Destructive SQL Commands",
                    "Ask before running DROP, TRUNCATE, FLUSH, or DELETE/UPDATE without WHERE",
                    self.prefs.confirm_destructive_sql,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.confirm_destructive_sql = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let interval = self.prefs.update_interval_hours.max(1);
                let update_hint = format!(
                    "Check on launch, at most once every {interval} {}",
                    if interval == 1 { "hour" } else { "hours" }
                );
                let auto_upd_toggle = self.toggle_setting_row(
                    "sw-auto-updates",
                    "Check for Updates Automatically",
                    &update_hint,
                    self.prefs.auto_check_updates,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.auto_check_updates = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let beta_upd_toggle = self.toggle_setting_row(
                    "sw-beta-updates",
                    "Include Beta Channel Releases",
                    "Receive early beta releases and preview features",
                    self.prefs.include_beta_updates,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.include_beta_updates = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let check_now_btn = h_flex().pt_1().justify_end().child(
                    Button::new("cust-check-updates")
                        .outline()
                        .compact()
                        .with_size(btn_sz)
                        .icon(IconName::Zap)
                        .label("Check for Updates Now")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_updates_modal = true;
                            this.trigger_update_check(false, window, cx);
                        })),
                );
                let card_body = v_flex()
                    .w_full()
                    .gap_2()
                    .child(timeout_row)
                    .child(hist_row)
                    .child(confirm_destructive_toggle)
                    .child(auto_upd_toggle)
                    .child(beta_upd_toggle)
                    .child(check_now_btn);
                Some(
                    v_flex().w_full().min_w_0().gap_0().child(self.setting_card(
                        "Engine Safety & Auto Updates",
                        "Protect remote DB servers and stay up to date.",
                        theme,
                        cx,
                        move |card| card.child(card_body),
                    )),
                )
            } else {
                None
            };
            let limits_node = self.wrap_tree_node(
                "leaf:limits",
                1,
                "L2 ENGINE & UPDATES",
                "Query Timeouts, History & Updates",
                "Safety query caps, retained history count & release update channel",
                limits_open,
                theme,
                window,
                cx,
                limits_body,
            );

            Some(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_0()
                    .child(surfaces_node)
                    .child(focus_node)
                    .child(limits_node),
            )
        } else {
            None
        };
        self.wrap_tree_node(
            "branch:workspace",
            0,
            "L1 WORKSPACE",
            "Workspace, Surfaces, Focus & Updates",
            "Chrome rounding, backdrop blur, focus outline, explorer tree depth & updates",
            branch_open,
            theme,
            window,
            cx,
            branch_body,
        )
    }

    fn render_grid_settings_branch(
        &self,
        force_open: bool,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let branch_open = self.is_tree_node_open("branch:grid", force_open);
        let branch_body = if branch_open {
            let btn_sz = adaptive_control_size(&self.prefs);

            let behavior_open = self.is_tree_node_open("leaf:grid_behavior", force_open);
            let behavior_body = if behavior_open {
                let table_preset_row = v_flex()
                    .gap_1()
                    .pt_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child("Table Style Preset"),
                    )
                    .child(
                        h_flex().flex_wrap().gap_1().children(
                            [
                                ("kosh-modern", "Kosh Modern"),
                                ("kosh-classic", "Kosh Classic"),
                                ("dbeaver", "DBeaver"),
                                ("datagrip", "DataGrip"),
                            ]
                            .into_iter()
                            .map(|(pid, lbl)| {
                                let active = self.prefs.grid_table_preset == pid;
                                let pid_s = pid.to_string();
                                let b = Button::new(SharedString::from(format!("tbl-preset-{pid}")))
                                    .compact()
                                    .with_size(btn_sz)
                                    .label(lbl);
                                (if active { b.primary() } else { b.outline() }).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.prefs.apply_table_preset(&pid_s);
                                        this.apply_preferences(cx);
                                    }),
                                )
                            }),
                        ),
                    );
                let lines_mode_row = v_flex()
                    .gap_1()
                    .pt_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child("Grid Borders / Rules"),
                    )
                    .child(
                        h_flex().flex_wrap().gap_1().children(
                            [
                                ("both", "Both"),
                                ("horizontal", "Horizontal Only"),
                                ("vertical", "Vertical Only"),
                                ("none", "Clean / None"),
                            ]
                            .into_iter()
                            .map(|(m, lbl)| {
                                let active = self.prefs.grid_lines_mode == m;
                                let ms = m.to_string();
                                let b = Button::new(SharedString::from(format!("glines-{m}")))
                                    .compact()
                                    .with_size(btn_sz)
                                    .label(lbl);
                                (if active { b.primary() } else { b.outline() }).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.prefs.grid_lines_mode = ms.clone();
                                        this.apply_preferences(cx);
                                    }),
                                )
                            }),
                        ),
                    );
                let bool_style_row = v_flex()
                    .gap_1()
                    .pt_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child("Boolean Value Rendering"),
                    )
                    .child(
                        h_flex().flex_wrap().gap_1().children(
                            [
                                ("text", "Monospace Text"),
                                ("checkbox", "Checkbox"),
                                ("pill", "Status Pill"),
                            ]
                            .into_iter()
                            .map(|(m, lbl)| {
                                let active = self.prefs.grid_bool_style == m;
                                let ms = m.to_string();
                                let b = Button::new(SharedString::from(format!("gbool-{m}")))
                                    .compact()
                                    .with_size(btn_sz)
                                    .label(lbl);
                                (if active { b.primary() } else { b.outline() }).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.prefs.grid_bool_style = ms.clone();
                                        this.apply_preferences(cx);
                                    }),
                                )
                            }),
                        ),
                    );
                let null_text_row = v_flex()
                    .gap_1()
                    .pt_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child("NULL Display Placeholder"),
                    )
                    .child(
                        h_flex().flex_wrap().gap_1().children(
                            ["NULL", "[NULL]", "null", "∅", "—"]
                                .into_iter()
                                .enumerate()
                                .map(|(i, tok)| {
                                    let active = self.prefs.grid_null_display == tok;
                                    let ts = tok.to_string();
                                    let b = Button::new(SharedString::from(format!("gnull-{i}")))
                                        .compact()
                                        .with_size(btn_sz)
                                        .label(tok);
                                    (if active { b.primary() } else { b.outline() }).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.prefs.grid_null_display = ts.clone();
                                            this.apply_preferences(cx);
                                        }),
                                    )
                                }),
                        ),
                    );
                let pinned_cols_row = v_flex()
                    .gap_1()
                    .pt_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child("Frozen Leading Data Columns"),
                    )
                    .child(
                        h_flex().flex_wrap().gap_1().children(
                            (0_usize..=4).map(|n| {
                                let active = self.prefs.pinned_data_cols == n;
                                let lbl = if n == 0 {
                                    "None".to_string()
                                } else {
                                    format!("First {n}")
                                };
                                let b = Button::new(SharedString::from(format!("gpin-cols-{n}")))
                                    .compact()
                                    .with_size(btn_sz)
                                    .label(lbl);
                                (if active { b.primary() } else { b.outline() }).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.prefs.pinned_data_cols = n;
                                        this.apply_preferences(cx);
                                    }),
                                )
                            }),
                        ),
                    );
                let row_h_slider = self.slider_row(
                    "Grid Row Height",
                    "Vertical height of each row",
                    format!("{:.0} px", self.prefs.grid_row_height),
                    &self.row_height_slider,
                    theme,
                    cx,
                );
                let prog_batch_row = v_flex()
                    .gap_1()
                    .pt_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child("Progressive Scroll Batch Size"),
                    )
                    .child(
                        h_flex().flex_wrap().gap_1().children(
                            [50_usize, 100, 200, 500, 1000]
                                .into_iter()
                                .map(|n| {
                                    let active = self.prefs.progressive_page_size == n;
                                    let b = Button::new(SharedString::from(format!("prog-sz-{n}")))
                                        .compact()
                                        .with_size(btn_sz)
                                        .label(format!("{n} rows"));
                                    (if active { b.primary() } else { b.outline() }).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.prefs.progressive_page_size = n;
                                            this.apply_preferences(cx);
                                        }),
                                    )
                                }),
                        ),
                    );
                let page_sz_slider = self.slider_row(
                    "SQL Console Query Cap",
                    "Max rows fetched per ad-hoc SQL statement",
                    format!("{} rows", self.prefs.page_size),
                    &self.page_size_slider,
                    theme,
                    cx,
                );
                let col_types_toggle = self.toggle_setting_row(
                    "sw-col-types",
                    "Show Column Types in Header",
                    "Display SQL/BSON data type badge directly beneath column names",
                    self.prefs.show_column_types,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.show_column_types = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let pin_serial_toggle = self.toggle_setting_row(
                    "sw-pin-serial",
                    "Pin Sl. No. (#) Column",
                    "Keep row numbers frozen while scrolling right",
                    self.prefs.pin_serial_column,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.pin_serial_column = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let null_badge_toggle = self.toggle_setting_row(
                    "sw-null-badges",
                    "NULL Pill Badges",
                    "Render SQL NULL cells as high-contrast badges",
                    self.prefs.show_null_badges,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.show_null_badges = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let zebra_toggle = self.toggle_setting_row(
                    "sw-zebra-striping",
                    "Alternating Zebra Row Striping",
                    "Subtle alternating background tint on odd rows",
                    self.prefs.grid_zebra_striping,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.grid_zebra_striping = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let cell_outline_toggle = self.toggle_setting_row(
                    "sw-active-cell-outline",
                    "Active Cell Focus Border",
                    "Draw accented 2px border on currently active Data Grid cell",
                    self.prefs.grid_active_cell_outline,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.grid_active_cell_outline = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let agg_toggle = self.toggle_setting_row(
                    "sw-sel-aggregates",
                    "Status Bar Selection Aggregates",
                    "Compute live Count, Sum, Average, Min..Max when selecting multiple cells",
                    self.prefs.show_selection_aggregates,
                    theme,
                    cx.listener(|this, checked, _, cx| {
                        this.prefs.show_selection_aggregates = *checked;
                        this.apply_preferences(cx);
                    }),
                );
                let tr_fw_slider = self.slider_row(
                    "Transposed Field Column Width",
                    "Width of frozen Field/Column label pane in Rows <-> Cols view",
                    format!("{:.0} px", self.prefs.transposed_field_width),
                    &self.transposed_field_width_slider,
                    theme,
                    cx,
                );
                let tr_rw_slider = self.slider_row(
                    "Transposed Record Column Width",
                    "Width of each record column in transposed matrix view",
                    format!("{:.0} px", self.prefs.transposed_record_width),
                    &self.transposed_record_width_slider,
                    theme,
                    cx,
                );
                let tr_rh_slider = self.slider_row(
                    "Transposed Row Height",
                    "Vertical height of each field row in transposed matrix view",
                    format!("{:.0} px", self.prefs.transposed_row_height),
                    &self.transposed_row_height_slider,
                    theme,
                    cx,
                );
                let card_body = v_flex()
                    .w_full()
                    .gap_2()
                    .child(table_preset_row)
                    .child(lines_mode_row)
                    .child(bool_style_row)
                    .child(null_text_row)
                    .child(pinned_cols_row)
                    .child(row_h_slider)
                    .child(prog_batch_row)
                    .child(page_sz_slider)
                    .child(col_types_toggle)
                    .child(pin_serial_toggle)
                    .child(null_badge_toggle)
                    .child(zebra_toggle)
                    .child(cell_outline_toggle)
                    .child(agg_toggle)
                    .child(div().h(px(1.0)).w_full().my_1().bg(theme.border))
                    .child(tr_fw_slider)
                    .child(tr_rw_slider)
                    .child(tr_rh_slider);
                Some(
                    v_flex().w_full().min_w_0().gap_0().child(self.setting_card(
                        "Data Grid Layout & Progressive Loading",
                        "Control row spacing, progressive scroll chunks, pinned gutter, and NULL styling.",
                        theme,
                        cx,
                        move |card| card.child(card_body),
                    )),
                )
            } else {
                None
            };
            let behavior_node = self.wrap_tree_node(
                "leaf:grid_behavior",
                1,
                "L2 GRID LAYOUT",
                "Display, Progressive Paging & Header Badges",
                "Row height, lazy scroll batch size, query page cap, pinned #, NULL pills",
                behavior_open,
                theme,
                window,
                cx,
                behavior_body,
            );

            let types_open = self.is_tree_node_open(
                "leaf:grid_types",
                force_open || self.expanded_type_style_cat.is_some(),
            );
            let types_body = if types_open {
                let mut type_rows: Vec<gpui::AnyElement> = Vec::new();
                for cat in DataTypeCategory::all().iter().copied() {
                    let st = style_for_category(&self.prefs.grid_type_styles, cat).clone();
                    let (cat_icon, cat_col) = column_type_visual(
                        cat.id(),
                        false,
                        theme,
                        &self.prefs.grid_type_styles,
                    );
                    let is_color_tray_open = self.expanded_type_style_cat == Some(cat);
                    let is_custom_hex = st.color.trim().starts_with('#');
                    let resolved_col = resolve_grid_color(&st.color, theme);
                    let initial_hex = hsla_to_hex(resolved_col);
                    let active_color_name: String = if is_custom_hex {
                        st.color.trim().to_ascii_uppercase()
                    } else {
                        GRID_COLOR_PRESETS
                            .iter()
                            .find(|&&(tok, _, _)| st.color.eq_ignore_ascii_case(tok))
                            .map(|&(_, lbl, _)| lbl.to_string())
                            .unwrap_or_else(|| "Auto".to_string())
                    };
                    let sw_fh = window
                        .use_keyed_state(
                            SharedString::from(format!("fh-gc-trig-{}", cat.id())),
                            cx,
                            |_, cx| cx.focus_handle().tab_stop(true),
                        )
                        .read(cx)
                        .clone();
                    let sw_focused = sw_fh.is_focused(window);
                    let sw_fh_click = sw_fh.clone();

                    let mut tray_presets: Vec<gpui::AnyElement> = Vec::new();
                    if is_color_tray_open {
                        for &(tok, lbl, swatch_hex) in GRID_COLOR_PRESETS {
                            let active = st.color.eq_ignore_ascii_case(tok);
                            let dot = if tok == "auto" {
                                theme.text_primary
                            } else {
                                hex_hsla(swatch_hex)
                            };
                            let tok_s = tok.to_string();
                            let pfh = window
                                .use_keyed_state(
                                    SharedString::from(format!("fh-gc-{}-{tok}", cat.id())),
                                    cx,
                                    |_, cx| cx.focus_handle().tab_stop(true),
                                )
                                .read(cx)
                                .clone();
                            let pf_focused = pfh.is_focused(window);
                            let pfh_click = pfh.clone();
                            let tok_kb = tok_s.clone();

                            tray_presets.push(
                                h_flex()
                                    .id(SharedString::from(format!("gc-{}-{tok}", cat.id())))
                                    .track_focus(&pfh)
                                    .h(px(20.0))
                                    .px_1p5()
                                    .gap_1()
                                    .items_center()
                                    .rounded(r_xs(cx))
                                    .cursor_pointer()
                                    .bg(if active {
                                        dot.opacity(0.18)
                                    } else {
                                        theme.bg_base.opacity(0.75)
                                    })
                                    .border_1()
                                    .border_color(if active { dot } else { theme.border })
                                    .hover(|s| s.border_color(dot.opacity(0.7)))
                                    .focus_ring(pf_focused, px(0.), window, cx)
                                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                            cx.stop_propagation();
                                            style_for_category_mut(
                                                &mut this.prefs.grid_type_styles,
                                                cat,
                                            )
                                            .color = tok_kb.clone();
                                            this.apply_preferences(cx);
                                        }
                                    }))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        window.focus(&pfh_click);
                                        style_for_category_mut(
                                            &mut this.prefs.grid_type_styles,
                                            cat,
                                        )
                                        .color = tok_s.clone();
                                        this.apply_preferences(cx);
                                    }))
                                    .child(
                                        div()
                                            .size(px(8.0))
                                            .rounded(r_pill(cx))
                                            .bg(dot),
                                    )
                                    .child(
                                        div()
                                            .text_size(rems(0.78))
                                            .text_color(if active {
                                                theme.text_primary
                                            } else {
                                                theme.text_muted
                                            })
                                            .child(lbl),
                                    )
                                    .into_any_element(),
                            );
                        }
                    }

                    let color_tray_trigger = h_flex()
                        .id(SharedString::from(format!("gc-trig-{}", cat.id())))
                        .track_focus(&sw_fh)
                        .h(px(22.0))
                        .px_1p5()
                        .gap_1()
                        .items_center()
                        .rounded(r_xs(cx))
                        .cursor_pointer()
                        .bg(if is_color_tray_open {
                            resolved_col.opacity(0.18)
                        } else {
                            theme.bg_surface.opacity(0.75)
                        })
                        .border_1()
                        .border_color(if is_color_tray_open {
                            resolved_col
                        } else {
                            theme.border
                        })
                        .hover(|s| s.border_color(theme.accent))
                        .focus_ring(sw_focused, px(0.), window, cx)
                        .tooltip(|window, cx| {
                            Tooltip::new("Toggle color presets (Enter/Space)")
                                .build(window, cx)
                        })
                        .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                            if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                                cx.stop_propagation();
                                this.expanded_type_style_cat =
                                    if this.expanded_type_style_cat == Some(cat) {
                                        None
                                    } else {
                                        Some(cat)
                                    };
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.focus(&sw_fh_click);
                            this.expanded_type_style_cat =
                                if this.expanded_type_style_cat == Some(cat) {
                                    None
                                } else {
                                    Some(cat)
                                };
                            cx.notify();
                        }))
                        .child(
                            div()
                                .size(px(8.0))
                                .rounded(r_pill(cx))
                                .bg(resolved_col),
                        )
                        .child(
                            div()
                                .text_size(rems(0.78))
                                .text_color(theme.text_primary)
                                .child(active_color_name),
                        )
                        .child(
                            Icon::new(if is_color_tray_open {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            })
                            .size(px(10.0))
                            .text_color(theme.text_muted),
                        );

                    let align_btns = h_flex().flex_shrink_0().gap_0p5().children(
                        [
                            (GridTextAlign::Left, "L", "Align Left"),
                            (GridTextAlign::Center, "C", "Align Center"),
                            (GridTextAlign::Right, "R", "Align Right"),
                        ]
                        .into_iter()
                        .map(|(align, short_lbl, tip)| {
                            let active = st.align == align;
                            let btn = Button::new(SharedString::from(format!(
                                "ga-{}-{}",
                                cat.id(),
                                align.label()
                            )))
                            .compact()
                            .with_size(btn_sz)
                            .label(short_lbl)
                            .tooltip(tip);
                            (if active { btn.primary() } else { btn.outline() })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    style_for_category_mut(
                                        &mut this.prefs.grid_type_styles,
                                        cat,
                                    )
                                    .align = align;
                                    this.apply_preferences(cx);
                                }))
                        }),
                    );

                    let init_h = initial_hex.clone();
                    let picker_btn = Button::new(SharedString::from(format!("gc-pick-{}", cat.id())))
                        .outline()
                        .compact()
                        .with_size(btn_sz)
                        .icon(IconName::Palette)
                        .tooltip("Open Visual Color Picker or Enter Hex")
                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                            let p = ev.position();
                            let pos = if f32::from(p.x) <= 1.0 && f32::from(p.y) <= 1.0 {
                                let vp = window.viewport_size();
                                gpui::point(vp.width * 0.5 - px(138.0), vp.height * 0.4)
                            } else {
                                p
                            };
                            this.open_color_picker(
                                ColorPickerTarget::GridTypeColor(cat),
                                cat.label(),
                                &init_h,
                                pos,
                                window,
                                cx,
                            );
                        }));

                    let mut row_col = v_flex()
                        .id(SharedString::from(format!("gtype-{}", cat.id())))
                        .w_full()
                        .px_3()
                        .py_1p5()
                        .gap_1p5()
                        .border_b_1()
                        .border_color(theme.border.opacity(0.5))
                        .child(
                            h_flex()
                                .flex_wrap()
                                .justify_between()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w(px(96.0))
                                        .gap_1p5()
                                        .items_center()
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_color(cat_col)
                                                .child(Icon::new(cat_icon).size(px(13.5))),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.text_primary)
                                                .child(cat.label()),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .flex_wrap()
                                        .gap_1()
                                        .items_center()
                                        .child(align_btns)
                                        .child(color_tray_trigger)
                                        .child(picker_btn),
                                ),
                        );
                    if is_color_tray_open {
                        row_col = row_col.child(
                            h_flex()
                                .flex_wrap()
                                .gap_1()
                                .pt_1()
                                .items_center()
                                .children(tray_presets),
                        );
                    }
                    type_rows.push(row_col.into_any_element());
                }

                let header_bar = h_flex()
                    .flex_wrap()
                    .gap_1p5()
                    .px_3()
                    .pt_2()
                    .pb_1p5()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.65))
                    .child(
                        div()
                            .text_size(rems(0.74))
                            .text_color(theme.text_muted)
                            .child("Pick alignment and expand presets or open color picker."),
                    )
                    .child(
                        Button::new("reset-grid-types")
                            .outline()
                            .compact()
                            .with_size(btn_sz)
                            .icon(IconName::Undo2)
                            .label("Reset Defaults")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.prefs.grid_type_styles = GridTypeStyles::default();
                                this.apply_preferences(cx);
                            })),
                    );
                Some(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_0()
                        .child(header_bar)
                        .children(type_rows),
                )
            } else {
                None
            };
            let types_node = self.wrap_tree_node(
                "leaf:grid_types",
                1,
                "L2 TYPE STYLES",
                "Column Type Colors & Alignment",
                "Per-type value color and horizontal alignment across every result grid",
                types_open,
                theme,
                window,
                cx,
                types_body,
            );

            Some(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_0()
                    .child(behavior_node)
                    .child(types_node),
            )
        } else {
            None
        };
        self.wrap_tree_node(
            "branch:grid",
            0,
            "L1 DATA GRID",
            "Data Grid, Paging & Type Formatting",
            "Row height, progressive scroll batches, WHERE bar, column types & per-type styling",
            branch_open,
            theme,
            window,
            cx,
            branch_body,
        )
    }

    fn render_fonts_settings_branch(
        &self,
        force_open: bool,
        font_filter: &str,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let branch_open = self.is_tree_node_open("branch:fonts", force_open);
        let branch_body = if branch_open {
            let btn_sz = adaptive_control_size(&self.prefs);
            let in_sz = adaptive_input_size(&self.prefs);

            let sizes_open = self.is_tree_node_open("leaf:font_sizes", force_open);
            let sizes_body = if sizes_open {
                let ui_sz = self.slider_row(
                    "UI Font Size",
                    "Controls sidebars, tabs, menus, and setting labels",
                    format!("{:.1} px", self.prefs.ui_font_size),
                    &self.ui_font_size_slider,
                    theme,
                    cx,
                );
                let scale_row = self.slider_row(
                    "UI Scale (Zoom · Mod + / -)",
                    "Global DPI scaling across every pane and toolbar",
                    format!("{:.0}%", self.prefs.ui_scale * 100.0),
                    &self.ui_scale_slider,
                    theme,
                    cx,
                );
                let code_sz = self.slider_row(
                    "Code & Grid Font",
                    "Monospace size for SQL console and table cells",
                    format!("{:.1} px", self.prefs.editor_font_size),
                    &self.font_size_slider,
                    theme,
                    cx,
                );
                let card_body = v_flex()
                    .w_full()
                    .gap_2()
                    .child(ui_sz)
                    .child(scale_row)
                    .child(code_sz);
                Some(
                    v_flex().w_full().min_w_0().gap_0().child(self.setting_card(
                        "Sizes & Scale",
                        "Fine-tune UI chrome vs code readability.",
                        theme,
                        cx,
                        move |card| card.child(card_body),
                    )),
                )
            } else {
                None
            };
            let sizes_node = self.wrap_tree_node(
                "leaf:font_sizes",
                1,
                "L2 SIZING",
                "Font Sizes & Global Zoom",
                "Scale text independently for chrome labels vs SQL & table cells",
                sizes_open,
                theme,
                window,
                cx,
                sizes_body,
            );

            let families_open = self.is_tree_node_open("leaf:font_families", force_open);
            let families_body = if families_open {
                let matching_fonts: Vec<String> = if font_filter.is_empty() {
                    self.available_fonts.iter().take(28).cloned().collect()
                } else {
                    let mut scored_fonts: Vec<(i32, &String)> = self
                        .available_fonts
                        .iter()
                        .filter_map(|f| fuzzy_match_score(font_filter, f).map(|s| (s, f)))
                        .collect();
                    scored_fonts.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
                    scored_fonts.into_iter().take(28).map(|(_, f)| f.clone()).collect()
                };

                let mut font_rows: Vec<gpui::AnyElement> = Vec::with_capacity(matching_fonts.len());
                for (ix, fname) in matching_fonts.into_iter().enumerate() {
                    let f_ui = fname.clone();
                    let f_mono = fname.clone();
                    let is_mono_built_in = ui_assets::BUNDLED_MONO_FONTS.contains(&fname.as_str());
                    let ui_active = self.prefs.ui_font_family == fname;
                    let mono_active = self.prefs.mono_font_family == fname;
                    let preview_name = if fname == ".SystemUIFont" {
                        "System Native"
                    } else {
                        fname.as_str()
                    };
                    let preview_sample = if is_mono_built_in {
                        format!("{preview_name} · SELECT 123, 'UTF-8'")
                    } else {
                        format!("{preview_name} · Crisp Native UI")
                    };
                    let ui_btn = {
                        let b = Button::new(("set-ui-f", ix))
                            .compact()
                            .with_size(btn_sz)
                            .label("UI");
                        (if ui_active { b.primary() } else { b.outline() }).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.select_ui_font(&f_ui, cx);
                            },
                        ))
                    };
                    let mut actions = h_flex().flex_none().gap_1().child(ui_btn);
                    if is_mono_built_in {
                        let mo_btn = {
                            let b = Button::new(("set-mo-f", ix))
                                .compact()
                                .with_size(btn_sz)
                                .label("Mono");
                            (if mono_active { b.primary() } else { b.outline() }).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.select_mono_font(&f_mono, cx);
                                }),
                            )
                        };
                        actions = actions.child(mo_btn);
                    }
                    font_rows.push(
                        h_flex()
                            .id(("kosh-font", ix))
                            .w_full()
                            .flex_wrap()
                            .px_3()
                            .py_1p5()
                            .justify_between()
                            .items_center()
                            .gap_1p5()
                            .border_b_1()
                            .border_color(theme.border.opacity(0.45))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(110.0))
                                    .text_xs()
                                    .font_family(SharedString::from(fname))
                                    .truncate()
                                    .child(preview_sample),
                            )
                            .child(actions)
                            .into_any_element(),
                    );
                }

                Some(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_0()
                        .child(
                            v_flex()
                                .w_full()
                                .px_3()
                                .py_2()
                                .gap_1()
                                .border_b_1()
                                .border_color(theme.border.opacity(0.65))
                                .text_xs()
                                .child(
                                    div()
                                        .font_family(SharedString::from(
                                            self.prefs.ui_font_family.clone(),
                                        ))
                                        .truncate()
                                        .child(format!(
                                            "Active UI: {}",
                                            if self.prefs.ui_font_family == ".SystemUIFont" {
                                                "System Native (.SystemUIFont)"
                                            } else {
                                                &self.prefs.ui_font_family
                                            }
                                        )),
                                )
                                .child(
                                    div()
                                        .font_family(SharedString::from(
                                            self.prefs.mono_font_family.clone(),
                                        ))
                                        .text_color(theme.accent)
                                        .truncate()
                                        .child(format!(
                                            "Code/Mono ({}): SELECT id, 'UTF-8 +/- alpha' FROM shifts;",
                                            self.prefs.mono_font_family
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .px_3()
                                .py_1p5()
                                .border_b_1()
                                .border_color(theme.border.opacity(0.55))
                                .child(Input::new(&self.font_filter_input).with_size(in_sz)),
                        )
                        .children(font_rows),
                )
            } else {
                None
            };
            let families_node = self.wrap_tree_node(
                "leaf:font_families",
                1,
                "L2 FAMILIES",
                "Bundled UI & Code Fonts",
                "Zero-dependency embedded UTF-8 fonts guaranteed identical on every OS",
                families_open,
                theme,
                window,
                cx,
                families_body,
            );

            Some(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_0()
                    .child(sizes_node)
                    .child(families_node),
            )
        } else {
            None
        };
        self.wrap_tree_node(
            "branch:fonts",
            0,
            "L1 FONTS",
            "Typography, Zoom & Bundled Fonts",
            "UI scale, font sizes, and crisp bundled cross-platform UI & monospace fonts",
            branch_open,
            theme,
            window,
            cx,
            branch_body,
        )
    }

    fn render_themes_settings_branch(
        &self,
        force_open: bool,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let branch_open = self.is_tree_node_open("branch:themes", force_open);
        let branch_body = if branch_open {
            let in_sz = adaptive_input_size(&self.prefs);

            let gallery_open = self.is_tree_node_open("leaf:theme_gallery", force_open);
            let gallery_body = if gallery_open {
                let themes = self.extensions.themes();
                let dark_group = self.render_theme_gallery_group(
                    "DARK & OLED DISPLAYS",
                    &themes,
                    true,
                    theme,
                    window,
                    cx,
                );
                let light_group = self.render_theme_gallery_group(
                    "LIGHT & DAYLIGHT DISPLAYS",
                    &themes,
                    false,
                    theme,
                    window,
                    cx,
                );
                Some(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_0()
                        .child(dark_group)
                        .child(light_group),
                )
            } else {
                None
            };
            let gallery_node = self.wrap_tree_node(
                "leaf:theme_gallery",
                1,
                "L2 PRESETS",
                "Display-Calibrated Theme Presets",
                "OLED pure black, low-glare studio, and daylight high-contrast presets",
                gallery_open,
                theme,
                window,
                cx,
                gallery_body,
            );

            let creator_open = self.is_tree_node_open("leaf:theme_creator", force_open);
            let creator_body = if creator_open {
                Some(
                    v_flex()
                        .w_full()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .child(
                                    div()
                                        .flex_1()
                                        .child(Input::new(&self.theme_creator.name_input).with_size(in_sz)),
                                )
                                .child(
                                    Switch::new("tc-dark-sw")
                                        .with_size(in_sz)
                                        .checked(self.theme_creator.is_dark)
                                        .label("Dark")
                                        .on_click(cx.listener(|this, v, _, cx| {
                                            this.theme_creator.is_dark = *v;
                                            this.preview_theme_creator_live(cx);
                                        })),
                                ),
                        )
                        .child(Input::new(&self.theme_creator.id_input).with_size(in_sz))
                        .child(self.color_swatch_row("bg_base", "Background", &self.theme_creator.bg_base_input, theme, window, cx))
                        .child(self.color_swatch_row("bg_sidebar", "Sidebar / Dock", &self.theme_creator.bg_sidebar_input, theme, window, cx))
                        .child(self.color_swatch_row("bg_surface", "Surface", &self.theme_creator.bg_surface_input, theme, window, cx))
                        .child(self.color_swatch_row("border", "Border", &self.theme_creator.border_input, theme, window, cx))
                        .child(self.color_swatch_row("accent", "Accent", &self.theme_creator.accent_input, theme, window, cx))
                        .child(self.color_swatch_row("text_primary", "Text Primary", &self.theme_creator.text_primary_input, theme, window, cx))
                        .child(self.color_swatch_row("selection_bg", "Selection", &self.theme_creator.selection_bg_input, theme, window, cx))
                        .child(self.color_swatch_row("success", "Success", &self.theme_creator.success_input, theme, window, cx))
                        .child(self.color_swatch_row("warning", "Warning", &self.theme_creator.warning_input, theme, window, cx))
                        .child(self.color_swatch_row("danger", "Danger", &self.theme_creator.danger_input, theme, window, cx))
                        .child(
                            Button::new("save-custom-theme-btn")
                                .primary()
                                .with_size(in_sz)
                                .label("Save Custom Theme Pack")
                                .on_click(cx.listener(|this, _, _, cx| this.save_theme_creator_pack(cx))),
                        ),
                )
            } else {
                None
            };
            let creator_node = self.wrap_tree_node(
                "leaf:theme_creator",
                1,
                "L2 PALETTE STUDIO",
                "Custom Theme Authoring (Live Preview)",
                "Edit every semantic token with visual color picker or hex & save to extensions",
                creator_open,
                theme,
                window,
                cx,
                creator_body,
            );

            Some(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_0()
                    .child(gallery_node)
                    .child(creator_node),
            )
        } else {
            None
        };
        self.wrap_tree_node(
            "branch:themes",
            0,
            "L1 THEMES",
            "Themes & Live Palette Studio",
            "Switch curated OLED, Dark & Daylight palettes or author custom JSON themes",
            branch_open,
            theme,
            window,
            cx,
            branch_body,
        )
    }

    pub(super) fn render_customize_panel(
        &self,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let btn_sz = adaptive_control_size(&self.prefs);
        let search_raw = self.customize_filter_input.read(cx).value().trim().to_ascii_lowercase();
        let is_searching = !search_raw.is_empty();
        let matches_kw = |haystack: &str| -> bool {
            !is_searching
                || ui_components::command_palette::fuzzy_matches(&search_raw, haystack)
        };
        let font_filter = if is_searching {
            search_raw.clone()
        } else {
            self.font_filter_input.read(cx).value().trim().to_ascii_lowercase()
        };

        let show_ws_branch =
            matches_kw("workspace layout chrome corner rounding gap opacity blur vibrancy focus ring explorer timeout history update beta link active inspector destructive");
        let show_grid_branch =
            matches_kw("data grid transpose transposed field record height progressive scroll page limit type color alignment pin freeze serial null where preset dbeaver datagrip kosh zebra checkbox aggregate");
        let show_fonts_branch =
            matches_kw("font typography zoom scale size ui mono family ibm plex inter lilex jetbrains fira space");
        let show_themes_branch =
            matches_kw("theme palette oled dark light contrast color picker custom");
        let show_keys_branch =
            matches_kw("shortcut keyboard keymap keybinding transpose find grid filter");

        let mut scroll_body = v_flex()
            .id("cust-tree-scroll")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_scrollbar()
            .p_0()
            .pb_2()
            .gap_0();

        if is_searching || self.customize_tab == CustomizeTab::Appearance {
            if !is_searching || matches_kw("theme layout shelf single grip compact header console tabs toolbar size default view where") {
                scroll_body = scroll_body.child(self.render_root_settings_node(is_searching, theme, window, cx));
            }
            if show_ws_branch {
                scroll_body = scroll_body.child(self.render_workspace_settings_branch(is_searching, theme, window, cx));
            }
            if show_grid_branch {
                scroll_body = scroll_body.child(self.render_grid_settings_branch(is_searching, theme, window, cx));
            }
            if show_fonts_branch {
                scroll_body = scroll_body.child(self.render_fonts_settings_branch(is_searching, &font_filter, theme, window, cx));
            }
            if show_themes_branch {
                scroll_body = scroll_body.child(self.render_themes_settings_branch(is_searching, theme, window, cx));
            }
            if show_keys_branch {
                let keys_open = self.is_tree_node_open("branch:shortcuts", is_searching);
                let keys_body = keys_open.then(|| {
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_0()
                        .child(self.render_shortcut_editor(theme, "studio-tree-kb", cx))
                });
                scroll_body = scroll_body.child(self.wrap_tree_node(
                    "branch:shortcuts",
                    0,
                    "L1 KEYMAP",
                    "Keyboard Shortcuts & Bindings",
                    "Customize any workspace, console, navigation, or data grid shortcut",
                    keys_open,
                    theme,
                    window,
                    cx,
                    keys_body,
                ));
            }
        } else {
            scroll_body = match self.customize_tab {
                CustomizeTab::DataGrid => scroll_body.child(self.render_grid_settings_branch(true, theme, window, cx)),
                CustomizeTab::Fonts => scroll_body.child(self.render_fonts_settings_branch(true, &font_filter, theme, window, cx)),
                CustomizeTab::ThemeStudio => scroll_body.child(self.render_themes_settings_branch(true, theme, window, cx)),
                CustomizeTab::Shortcuts => scroll_body.child(self.render_shortcut_editor(theme, "studio-kb", cx)),
                CustomizeTab::Appearance => scroll_body,
            };
        }

        v_flex()
            .size_full()
            .rounded_bl(cx.theme().panel_radius)
            .rounded_br(cx.theme().panel_radius)
            .bg(gpui::transparent_black())
            .overflow_hidden()
            .child(
                v_flex()
                    .w_full()
                    .p_1p5()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(140.0))
                                    .child(
                                        Input::new(&self.customize_filter_input)
                                            .with_size(btn_sz)
                                            .prefix(
                                                Icon::new(IconName::Search)
                                                    .size(px(12.0))
                                                    .text_color(theme.text_muted),
                                            )
                                            .cleanable(true),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_0p5()
                                    .flex_none()
                                    .items_center()
                                    .child(
                                        Button::new("cust-depth-root")
                                            .compact()
                                            .with_size(btn_sz)
                                            .label("Root")
                                            .tooltip("Show only top-layer essential settings")
                                            .map(|b| if self.customize_depth == 0 { b.primary() } else { b.ghost() })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.customize_depth = 0;
                                                this.customize_tab = CustomizeTab::Appearance;
                                                this.expanded_settings_branches.clear();
                                                this.expanded_settings_branches.insert("layer:root".to_string());
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("cust-expand-all")
                                            .ghost()
                                            .compact()
                                            .with_size(btn_sz)
                                            .icon(IconName::Plus)
                                            .tooltip("Expand all settings layers")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.customize_depth = 2;
                                                for id in [
                                                    "layer:root",
                                                    "branch:workspace",
                                                    "leaf:surfaces",
                                                    "leaf:focus",
                                                    "leaf:limits",
                                                    "branch:grid",
                                                    "leaf:grid_behavior",
                                                    "leaf:grid_types",
                                                    "branch:fonts",
                                                    "leaf:font_sizes",
                                                    "leaf:font_families",
                                                    "branch:themes",
                                                    "leaf:theme_gallery",
                                                    "leaf:theme_creator",
                                                    "branch:shortcuts",
                                                ] {
                                                    this.expanded_settings_branches.insert(id.to_string());
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("cust-collapse-all")
                                            .ghost()
                                            .compact()
                                            .with_size(btn_sz)
                                            .icon(IconName::Minus)
                                            .tooltip("Collapse sub-branches to layer overview")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.customize_depth = 1;
                                                this.expanded_settings_branches.clear();
                                                this.expanded_settings_branches.insert("layer:root".to_string());
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap_1()
                            .child(self.subtab_button("ct-app", "All Tree", self.customize_tab == CustomizeTab::Appearance, cx.listener(|this, _, _, cx| {
                                this.customize_tab = CustomizeTab::Appearance;
                                cx.notify();
                            })))
                            .child(self.subtab_button("ct-grid", "Grid", self.customize_tab == CustomizeTab::DataGrid, cx.listener(|this, _, _, cx| {
                                this.customize_tab = CustomizeTab::DataGrid;
                                this.expanded_settings_branches.insert("branch:grid".to_string());
                                this.expanded_settings_branches.insert("leaf:grid_behavior".to_string());
                                this.expanded_settings_branches.insert("leaf:grid_types".to_string());
                                cx.notify();
                            })))
                            .child(self.subtab_button("ct-font", "Fonts", self.customize_tab == CustomizeTab::Fonts, cx.listener(|this, _, _, cx| {
                                this.ensure_all_fonts_registered(cx);
                                this.customize_tab = CustomizeTab::Fonts;
                                this.expanded_settings_branches.insert("branch:fonts".to_string());
                                this.expanded_settings_branches.insert("leaf:font_sizes".to_string());
                                this.expanded_settings_branches.insert("leaf:font_families".to_string());
                                cx.notify();
                            })))
                            .child(self.subtab_button("ct-theme", "Themes", self.customize_tab == CustomizeTab::ThemeStudio, cx.listener(|this, _, _, cx| {
                                this.customize_tab = CustomizeTab::ThemeStudio;
                                this.expanded_settings_branches.insert("branch:themes".to_string());
                                this.expanded_settings_branches.insert("leaf:theme_gallery".to_string());
                                cx.notify();
                            })))
                            .child(self.subtab_button("ct-keys", "Shortcuts", self.customize_tab == CustomizeTab::Shortcuts, cx.listener(|this, _, _, cx| {
                                this.customize_tab = CustomizeTab::Shortcuts;
                                this.expanded_settings_branches.insert("branch:shortcuts".to_string());
                                cx.notify();
                            }))),
                    ),
            )
            .child(scroll_body)
    }

    pub(super) fn color_swatch_row(
        &self,
        field_key: &'static str,
        label: &'static str,
        input: &Entity<InputState>,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let hex = input.read(cx).value().to_string();
        let active = self
            .color_picker
            .as_ref()
            .is_some_and(|p| p.target == ColorPickerTarget::ThemeField(field_key));
        let initial_hex = hex.clone();
        let kb_hex = initial_hex.clone();
        let sw_fh = window
            .use_keyed_state(
                SharedString::from(format!("fh-tc-sw-{field_key}")),
                cx,
                |_, cx| cx.focus_handle().tab_stop(true),
            )
            .read(cx)
            .clone();
        let sw_focused = sw_fh.is_focused(window);
        let sw_fh_click = sw_fh.clone();

        h_flex()
            .flex_wrap()
            .gap_1p5()
            .items_center()
            .justify_between()
            .child(
                div()
                    .w(px(86.0))
                    .min_w(px(72.0))
                    .truncate()
                    .text_xs()
                    .text_color(theme.text_secondary)
                    .child(label),
            )
            .child(
                div()
                    .id(SharedString::from(format!("tc-swatch-{field_key}")))
                    .track_focus(&sw_fh)
                    .w(px(26.0))
                    .h(px(20.0))
                    .flex_shrink_0()
                    .rounded(r_xs(cx))
                    .border_1()
                    .border_color(if active { theme.accent } else { theme.border })
                    .bg(hex_hsla(&hex))
                    .focus_ring(sw_focused, px(0.), window, cx)
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme.accent))
                    .tooltip(|window, cx| {
                        Tooltip::new("Click or press Enter/Space to pick color").build(window, cx)
                    })
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            let vp = window.viewport_size();
                            this.open_color_picker(
                                ColorPickerTarget::ThemeField(field_key),
                                label,
                                &kb_hex,
                                gpui::point(vp.width * 0.5 - px(138.0), vp.height * 0.4),
                                window,
                                cx,
                            );
                        }
                    }))
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                        window.focus(&sw_fh_click);
                        let p = ev.position();
                        let pos = if f32::from(p.x) <= 1.0 && f32::from(p.y) <= 1.0 {
                            let vp = window.viewport_size();
                            gpui::point(vp.width * 0.5 - px(138.0), vp.height * 0.4)
                        } else {
                            p
                        };
                        this.open_color_picker(
                            ColorPickerTarget::ThemeField(field_key),
                            label,
                            &initial_hex,
                            pos,
                            window,
                            cx,
                        );
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(76.0))
                    .child(Input::new(input).with_size(adaptive_input_size(&self.prefs))),
            )
    }

    pub(super) fn open_color_picker(
        &mut self,
        target: ColorPickerTarget,
        title: &'static str,
        initial_hex: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (h, s, l) = hex_to_hsl_tuple(initial_hex);
        let init_text = if parse_hex_rgb(initial_hex).is_some() {
            let clean = initial_hex.trim().to_ascii_uppercase();
            if clean.starts_with('#') {
                clean
            } else {
                format!("#{clean}")
            }
        } else {
            hsl_to_hex(h, s, l)
        };
        let hex_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("#RRGGBB")
                .default_value(init_text)
        });
        let sub = cx.subscribe_in(&hex_input, window, move |this, entity, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::Change) {
                let raw = entity.read(cx).value().to_string();
                if let Some((r, g, b)) = parse_hex_rgb(&raw) {
                    let (nh, ns, nl) = rgb_to_hsl(r, g, b);
                    let hex_norm = format!("#{:02X}{:02X}{:02X}", r, g, b);
                    if let Some(picker) = &mut this.color_picker {
                        picker.hue = nh;
                        picker.sat = ns;
                        picker.light = nl;
                    }
                    this.apply_color_picker_hex_with_window(target, hex_norm, window, cx);
                }
            }
        });
        self.color_picker = Some(ActiveColorPicker {
            target,
            title,
            hue: h,
            sat: s,
            light: l,
            position,
            hex_input,
            _sub: sub,
        });
        cx.notify();
    }

    pub(super) fn set_color_picker_hsl(
        &mut self,
        hue: f32,
        sat: f32,
        light: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let h = hue.rem_euclid(360.0);
        let s = sat.clamp(0.0, 1.0);
        let l = light.clamp(0.0, 1.0);
        let hex = hsl_to_hex(h, s, l);
        let Some(target) = self.color_picker.as_ref().map(|p| p.target) else {
            return;
        };
        if let Some(picker) = &mut self.color_picker {
            picker.hue = h;
            picker.sat = s;
            picker.light = l;
            picker
                .hex_input
                .update(cx, |inp, cx| inp.set_value(hex.clone(), window, cx));
        }
        self.apply_color_picker_hex_with_window(target, hex, window, cx);
    }

    pub(super) fn apply_color_picker_hex_with_window(
        &mut self,
        target: ColorPickerTarget,
        hex: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            ColorPickerTarget::ThemeField(field_key) => {
                let target_input = match field_key {
                    "bg_base" => Some(self.theme_creator.bg_base_input.clone()),
                    "bg_sidebar" => Some(self.theme_creator.bg_sidebar_input.clone()),
                    "bg_surface" => Some(self.theme_creator.bg_surface_input.clone()),
                    "border" => Some(self.theme_creator.border_input.clone()),
                    "accent" => Some(self.theme_creator.accent_input.clone()),
                    "text_primary" => Some(self.theme_creator.text_primary_input.clone()),
                    "selection_bg" => Some(self.theme_creator.selection_bg_input.clone()),
                    "success" => Some(self.theme_creator.success_input.clone()),
                    "warning" => Some(self.theme_creator.warning_input.clone()),
                    "danger" => Some(self.theme_creator.danger_input.clone()),
                    _ => None,
                };
                if let Some(inp) = target_input {
                    inp.update(cx, |s, cx| s.set_value(hex, window, cx));
                    self.preview_theme_creator_live(cx);
                }
            }
            ColorPickerTarget::GridTypeColor(cat) => {
                style_for_category_mut(&mut self.prefs.grid_type_styles, cat).color = hex;
                self.apply_preferences(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn render_color_picker_popover(
        &self,
        theme: &ResolvedKoshTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(picker) = &self.color_picker else {
            return div().into_any_element();
        };
        let target = picker.target;
        let hue = picker.hue;
        let sat = picker.sat;
        let light = picker.light;
        let current_hex = hsl_to_hex(hue, sat, light);
        let current_col = hex_hsla(&current_hex);
        let vp = window.viewport_size();
        let pos = picker.position;

        let sats = [0.22_f32, 0.36, 0.50, 0.66, 0.80, 0.92, 1.0];
        let lights = [0.84_f32, 0.70, 0.56, 0.42, 0.28];
        let hues: [f32; 18] = [
            0.0, 20.0, 40.0, 60.0, 80.0, 100.0, 120.0, 140.0, 160.0, 180.0, 200.0, 220.0,
            240.0, 260.0, 280.0, 300.0, 320.0, 340.0,
        ];
        let grays: [f32; 10] = [0.05, 0.12, 0.20, 0.30, 0.42, 0.54, 0.66, 0.78, 0.90, 0.98];

        let btn_sz = adaptive_control_size(&self.prefs);
        let in_sz = adaptive_input_size(&self.prefs);
        let card = v_flex()
            .id("ws-color-picker-card")
            .occlude()
            .relative()
            .font_family(cx.theme().font_family.clone())
            .text_size(cx.theme().font_size)
            .w(px(276.0))
            .p_2p5()
            .gap_2()
            .rounded(r_lg(cx))
            .bg(theme.bg_popover)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(
                gpui::canvas(
                    |bounds, _, cx| {
                        let mut region = cx
                            .try_global::<FocusedPanelRegion>()
                            .copied()
                            .unwrap_or_default();
                        region.overlay_bounds = Some(bounds);
                        cx.set_global(region);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .w(px(18.0))
                                    .h(px(18.0))
                                    .rounded(r_xs(cx))
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(current_col),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.text_primary)
                                    .child(format!("Color · {}", picker.title)),
                            ),
                    )
                    .child(
                        Button::new("cp-close")
                            .ghost()
                            .with_size(btn_sz)
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.color_picker = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .gap(px(3.0))
                    .children(lights.into_iter().enumerate().map(|(li, l_step)| {
                        h_flex()
                            .gap(px(3.0))
                            .children(sats.into_iter().enumerate().map(|(si, s_step)| {
                                let tile_hex = hsl_to_hex(hue, s_step, l_step);
                                let selected = (s_step - sat).abs() < 0.08
                                    && (l_step - light).abs() < 0.08;
                                div()
                                    .id(("cp-sl", (li * 16 + si) as u64))
                                    .flex_1()
                                    .h(px(20.0))
                                    .rounded(r_xs(cx))
                                    .bg(hex_hsla(&tile_hex))
                                    .border_1()
                                    .border_color(if selected {
                                        hex_hsla("#FFFFFF")
                                    } else {
                                        theme.border.opacity(0.4)
                                    })
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.set_color_picker_hsl(hue, s_step, l_step, window, cx);
                                    }))
                            }))
                    })),
            )
            .child(
                v_flex()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(rems(0.76))
                            .text_color(theme.text_muted)
                            .child("Hue Spectrum"),
                    )
                    .child(
                        h_flex().gap(px(2.0)).children(hues.into_iter().enumerate().map(|(hi, h_deg)| {
                            let h_hex = hsl_to_hex(h_deg, 0.90, 0.56);
                            let active = (h_deg - hue).abs() < 12.0;
                            div()
                                .id(("cp-hue", hi))
                                .flex_1()
                                .h(px(14.0))
                                .rounded(px(2.0))
                                .bg(hex_hsla(&h_hex))
                                .border_1()
                                .border_color(if active {
                                    hex_hsla("#FFFFFF")
                                } else {
                                    gpui::transparent_black()
                                })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let ns = if sat < 0.08 { 0.85 } else { sat };
                                    this.set_color_picker_hsl(h_deg, ns, light, window, cx);
                                }))
                        })),
                    )
                    .child(
                        h_flex().gap(px(2.0)).children(grays.into_iter().enumerate().map(|(gi, l_val)| {
                            let g_hex = hsl_to_hex(0.0, 0.0, l_val);
                            let active = sat < 0.08 && (l_val - light).abs() < 0.06;
                            div()
                                .id(("cp-gray", gi))
                                .flex_1()
                                .h(px(12.0))
                                .rounded(px(2.0))
                                .bg(hex_hsla(&g_hex))
                                .border_1()
                                .border_color(if active {
                                    theme.accent
                                } else {
                                    theme.border.opacity(0.45)
                                })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_color_picker_hsl(hue, 0.0, l_val, window, cx);
                                }))
                        })),
                    ),
            )
            .child(
                v_flex()
                    .gap(px(4.0))
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .text_size(rems(0.78))
                            .text_color(theme.text_secondary)
                            .child(format!("H {:.0}° · S {:.0}% · L {:.0}%", hue, sat * 100.0, light * 100.0))
                            .child(
                                h_flex()
                                    .gap_0p5()
                                    .child(
                                        Button::new("cp-l-minus")
                                            .outline()
                                            .with_size(btn_sz)
                                            .label("Darker")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.set_color_picker_hsl(hue, sat, light - 0.08, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("cp-l-plus")
                                            .outline()
                                            .with_size(btn_sz)
                                            .label("Lighter")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.set_color_picker_hsl(hue, sat, light + 0.08, window, cx);
                                            })),
                                    ),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(div().flex_1().child(Input::new(&picker.hex_input).with_size(in_sz)))
                    .when_some(
                        match target {
                            ColorPickerTarget::GridTypeColor(cat) => Some(cat),
                            _ => None,
                        },
                        |row, cat| {
                            row.child(
                                Button::new("cp-auto-reset")
                                    .outline()
                                    .with_size(btn_sz)
                                    .label("Auto")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        style_for_category_mut(&mut this.prefs.grid_type_styles, cat)
                                            .color = "auto".to_string();
                                        this.color_picker = None;
                                        this.apply_preferences(cx);
                                    })),
                            )
                        },
                    )
                    .child(
                        Button::new("cp-done")
                            .primary()
                            .with_size(btn_sz)
                            .label("Done")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.color_picker = None;
                                cx.notify();
                            })),
                    ),
            );

        deferred(
            anchored().position(Point::default()).child(
                div()
                    .id("ws-color-picker-backdrop")
                    .w(vp.width)
                    .h(vp.height)
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.color_picker = None;
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _, _, cx| {
                            this.color_picker = None;
                            cx.notify();
                        }),
                    )
                    .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                    .child(
                        anchored()
                            .position(pos)
                            .anchor(Corner::TopLeft)
                            .snap_to_window_with_margin(px(8.0))
                            .child(card),
                    ),
            ),
        )
        .with_priority(4)
        .into_any_element()
    }

    pub(super) fn render_theme_gallery_group(
        &self,
        heading: &str,
        themes: &[KoshThemeSpec],
        want_dark: bool,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let active_canonical = KoshThemeSpec::canonical_id(&self.prefs.active_theme_id);
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        for t in themes.iter().filter(|t| t.is_dark == want_dark).cloned() {
            let active = t.id == self.prefs.active_theme_id || t.id == active_canonical;
            let hint = t.situation_hint();
            let tid = t.id.clone();
            let tid_kb = t.id.clone();
            let th_fh = window
                .use_keyed_state(
                    SharedString::from(format!("fh-theme-{}", t.id)),
                    cx,
                    |_, cx| cx.focus_handle().tab_stop(true),
                )
                .read(cx)
                .clone();
            let th_focused = th_fh.is_focused(window);
            let th_fh_click = th_fh.clone();

            rows.push(
                h_flex()
                    .id(SharedString::from(format!("theme-pick-{}", t.id)))
                    .track_focus(&th_fh)
                    .w_full()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.4))
                    .bg(if active { theme.accent_muted } else { gpui::transparent_black() })
                    .focus_ring(th_focused, px(0.), window, cx)
                    .cursor_pointer()
                    .hover(|s| {
                        if active {
                            s
                        } else {
                            s.bg(theme.bg_elevated)
                        }
                    })
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            this.select_theme(&tid_kb, window, cx);
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&th_fh_click);
                        this.select_theme(&tid, window, cx);
                    }))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_0p5()
                                    .flex_none()
                                    .child(div().w(px(11.0)).h(px(11.0)).rounded(r_xs(cx)).border_1().border_color(theme.border).bg(hex_hsla(&t.bg_base)))
                                    .child(div().w(px(11.0)).h(px(11.0)).rounded(r_xs(cx)).border_1().border_color(theme.border).bg(hex_hsla(&t.bg_surface)))
                                    .child(div().w(px(11.0)).h(px(11.0)).rounded(r_xs(cx)).bg(hex_hsla(&t.border)))
                                    .child(div().w(px(11.0)).h(px(11.0)).rounded(r_xs(cx)).bg(hex_hsla(&t.accent))),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .truncate()
                                    .child(t.name),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(rems(0.76))
                            .text_color(if active { theme.text_primary } else { theme.text_muted })
                            .child(hint),
                    )
                    .into_any_element(),
            );
        }

        v_flex()
            .w_full()
            .gap_0()
            .border_b_1()
            .border_color(theme.border.opacity(0.65))
            .child(
                div()
                    .px_3()
                    .pt_2p5()
                    .pb_1()
                    .text_size(rems(0.76))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.text_secondary)
                    .child(heading.to_string()),
            )
            .children(rows)
    }

    pub(super) fn render_shortcut_editor(
        &self,
        theme: &ResolvedKoshTheme,
        id_prefix: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let categories = [
            ShortcutCategory::General,
            ShortcutCategory::Editor,
            ShortcutCategory::Navigation,
            ShortcutCategory::DataGrid,
        ];
        let kb_filter = self
            .customize_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();

        let btn_sz = adaptive_control_size(&self.prefs);
        v_flex()
            .id(SharedString::from(format!("{id_prefix}-scroll")))
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_scrollbar()
            .p_0()
            .pb_2()
            .gap_0()
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.65))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child("Click or press Enter on any pill to record a new key binding (Esc cancels)."),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{id_prefix}-reset-all")))
                            .ghost()
                            .with_size(btn_sz)
                            .label("Reset All Defaults")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.keymap.reset_all();
                                this.recording_shortcut_id = None;
                                this.sync_keymap(cx);
                                this.status_notice = "Restored all default keyboard shortcuts.".to_string();
                            })),
                    ),
            )
            .children(categories.into_iter().filter_map(|cat| {
                let items: Vec<_> = SHORTCUT_DESCRIPTORS
                    .iter()
                    .filter(|d| d.category == cat)
                    .filter(|d| {
                        kb_filter.is_empty()
                            || ui_components::command_palette::fuzzy_matches(&kb_filter, d.label)
                            || ui_components::command_palette::fuzzy_matches(&kb_filter, d.id)
                            || ui_components::command_palette::fuzzy_matches(
                                &kb_filter,
                                &self.keymap.display_for(d.id),
                            )
                    })
                    .collect();
                if items.is_empty() {
                    return None;
                }

                Some(v_flex()
                    .w_full()
                    .gap_0()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.65))
                    .child(
                        div()
                            .px_3()
                            .pt_2p5()
                            .pb_1()
                            .text_size(rems(0.76))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.text_secondary)
                            .child(cat.label().to_ascii_uppercase()),
                    )
                    .children(items.into_iter().map(|desc| {
                        let is_recording = self
                            .recording_shortcut_id
                            .as_deref()
                            == Some(desc.id);
                        let is_modified = self.keymap.binding(desc.id) != desc.default_binding;
                        let display_keys = if is_recording {
                            "Press keys...".to_string()
                        } else {
                            self.keymap.display_for(desc.id)
                        };
                        let action_id = desc.id.to_string();
                        let reset_id = desc.id.to_string();

                        h_flex()
                            .id(SharedString::from(format!("{id_prefix}-{}", desc.id)))
                            .w_full()
                            .px_3()
                            .py_1p5()
                            .gap_2()
                            .justify_between()
                            .items_center()
                            .border_b_1()
                            .border_color(if is_recording {
                                theme.accent
                            } else {
                                theme.border.opacity(0.4)
                            })
                            .bg(if is_recording {
                                theme.accent_muted
                            } else {
                                gpui::transparent_black()
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(rems(0.88))
                                    .text_color(theme.text_primary)
                                    .child(desc.label),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap_1p5()
                                    .items_center()
                                    .when(is_modified, |h| {
                                        h.child(
                                            Button::new(SharedString::from(format!(
                                                "{id_prefix}-rst-{}",
                                                desc.id
                                            )))
                                            .ghost()
                                            .with_size(btn_sz)
                                            .icon(IconName::Undo2)
                                            .tooltip("Restore default binding")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.keymap.reset_default(&reset_id);
                                                this.recording_shortcut_id = None;
                                                this.sync_keymap(cx);
                                            })),
                                        )
                                    })
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "{id_prefix}-bind-{}",
                                            desc.id
                                        )))
                                        .outline()
                                        .with_size(btn_sz)
                                        .label(display_keys)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if this.recording_shortcut_id.as_deref()
                                                == Some(action_id.as_str())
                                            {
                                                this.recording_shortcut_id = None;
                                            } else {
                                                this.recording_shortcut_id =
                                                    Some(action_id.clone());
                                            }
                                            cx.notify();
                                        })),
                                    ),
                            )
                    })))
            }))
    }

}
