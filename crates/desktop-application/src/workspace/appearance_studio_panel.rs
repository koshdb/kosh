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

use crate::data_grid::GridMetricsConfig;
use crate::theme_and_preferences_bridge::{
    DataTypeCategory, GRID_COLOR_PRESETS, ResolvedKoshTheme,
    adaptive_control_size, adaptive_input_size, apply_theme_and_prefs, column_type_visual,
    hex_hsla, r_lg, r_pill, r_xs, resolve_grid_color, scaled_px, style_for_category,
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
        for tab in &self.tabs {
            let theme = self.theme.clone();
            let row_h = self.prefs.grid_row_height;
            let hdr_h = f32::from(scaled_px(38.0, &self.prefs));
            let ctrl_sz = adaptive_control_size(&self.prefs);
            let show_null = self.prefs.show_null_badges;
            let pin_serial = self.prefs.pin_serial_column;
            let show_types = self.prefs.show_column_types;
            let type_styles = self.prefs.grid_type_styles.clone();
            tab.grid.update(cx, |g, cx| {
                g.set_theme_and_metrics(
                    GridMetricsConfig {
                        theme,
                        row_height: row_h,
                        header_height: hdr_h,
                        show_null_badges: show_null,
                        pin_serial_column: pin_serial,
                        show_column_types: show_types,
                        control_size: ctrl_sz,
                        type_styles,
                    },
                    cx,
                );
            });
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

    pub(super) fn render_customize_panel(
        &self,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let themes = self.extensions.themes();
        let btn_sz = adaptive_control_size(&self.prefs);
        let in_sz = adaptive_input_size(&self.prefs);
        let font_filter = self.font_filter_input.read(cx).value().trim().to_ascii_lowercase();
        let matching_fonts: Vec<String> = if font_filter.is_empty() {
            self.available_fonts.iter().take(28).cloned().collect()
        } else {
            let mut scored_fonts: Vec<(i32, &String)> = self
                .available_fonts
                .iter()
                .filter_map(|f| fuzzy_match_score(&font_filter, f).map(|s| (s, f)))
                .collect();
            scored_fonts.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
            scored_fonts.into_iter().take(28).map(|(_, f)| f.clone()).collect()
        };

        v_flex()
            .size_full()
            .rounded_bl(cx.theme().panel_radius)
            .rounded_br(cx.theme().panel_radius)
            .bg(gpui::transparent_black())
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .p_1p5()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(self.subtab_button("ct-app", "Appearance", self.customize_tab == CustomizeTab::Appearance, cx.listener(|this, _, _, cx| {
                        this.customize_tab = CustomizeTab::Appearance;
                        cx.notify();
                    })))
                    .child(self.subtab_button("ct-grid", "Grid", self.customize_tab == CustomizeTab::DataGrid, cx.listener(|this, _, _, cx| {
                        this.customize_tab = CustomizeTab::DataGrid;
                        cx.notify();
                    })))
                    .child(self.subtab_button("ct-font", "Fonts", self.customize_tab == CustomizeTab::Fonts, cx.listener(|this, _, _, cx| {
                        this.ensure_all_fonts_registered(cx);
                        this.customize_tab = CustomizeTab::Fonts;
                        cx.notify();
                    })))
                    .child(self.subtab_button("ct-keys", "Shortcuts", self.customize_tab == CustomizeTab::Shortcuts, cx.listener(|this, _, _, cx| {
                        this.customize_tab = CustomizeTab::Shortcuts;
                        cx.notify();
                    })))
                    .child(self.subtab_button("ct-theme", "Themes", self.customize_tab == CustomizeTab::ThemeStudio, cx.listener(|this, _, _, cx| {
                        this.customize_tab = CustomizeTab::ThemeStudio;
                        cx.notify();
                    }))),
            )
            .child(match self.customize_tab {
                CustomizeTab::Appearance => v_flex()
                    .id("cust-app-scroll")
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_scrollbar()
                    .p_0()
                    .pb_2()
                    .gap_0()
                    .child(
                        v_flex()
                            .w_full()
                            .min_w(scaled_px(250.0, &self.prefs))
                            .gap_0()
                            .child(self.setting_card(
                                "Workspace Layout",
                                "Arrange docked Explorer, Editor, Grid, and Inspector panels in one click.",
                                theme,
                                cx,
                                |card| {
                            card.child(
                                h_flex().flex_wrap().gap_1().children(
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
                                ),
                            )
                        },
                    ))
                    .child(self.setting_card(
                        "Typography & Scaling",
                        "Adjust interface size, full-window zoom, and SQL/grid readability.",
                        theme,
                        cx,
                        |card| {
                            card.child(self.slider_row(
                                "UI Font Size",
                                "Controls sidebars, tabs, menus, and setting labels",
                                format!("{:.1} px", self.prefs.ui_font_size),
                                &self.ui_font_size_slider,
                                theme,
                                cx,
                            ))
                            .child(self.slider_row(
                                "UI Scale (Zoom · ⌘/Ctrl + / -)",
                                "Global DPI scaling across every pane and toolbar",
                                format!("{:.0}%", self.prefs.ui_scale * 100.0),
                                &self.ui_scale_slider,
                                theme,
                                cx,
                            ))
                            .child(self.slider_row(
                                "Code & Grid Font",
                                "Monospace size for SQL console and table cells",
                                format!("{:.1} px", self.prefs.editor_font_size),
                                &self.font_size_slider,
                                theme,
                                cx,
                            ))
                            .child(
                                v_flex()
                                    .gap_1()
                                    .pt_0p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(theme.text_primary)
                                            .child("Control & Button Size"),
                                    )
                                    .child(
                                        div()
                                            .text_size(rems(0.74))
                                            .text_color(theme.text_muted)
                                            .child("Scales interactive buttons, inputs, checkboxes, and toolbar spacing."),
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
                                    ),
                            )
                        },
                    ))
                    .child(self.setting_card(
                        "Surfaces, Geometry & Backdrop",
                        "Shape panel corners, spacing between docks, and background translucency.",
                        theme,
                        cx,
                        |card| {
                            card.child(self.slider_row(
                                "Corner Rounding",
                                "Radius for buttons, inputs, tabs, and docked cards (0 px = square)",
                                format!("{:.0} px", self.prefs.border_radius),
                                &self.radius_slider,
                                theme,
                                cx,
                            ))
                            .child(self.slider_row(
                                "Panel Gap",
                                "Spacing gutter separating docked panels",
                                format!("{:.0} px", self.prefs.panel_gap),
                                &self.panel_gap_slider,
                                theme,
                                cx,
                            ))
                            .child(
                                v_flex()
                                    .gap_1()
                                    .pt_0p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(theme.text_primary)
                                            .child("Window Backdrop Mode"),
                                    )
                                    .child(
                                        div()
                                            .text_size(rems(0.74))
                                            .text_color(theme.text_muted)
                                            .child("Switch between solid opaque panels, blurred frost, or native OS vibrancy."),
                                    )
                                    .child(
                                        h_flex().flex_wrap().gap_1().children(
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
                                        ),
                                    ),
                            )
                            .child(self.slider_row(
                                "Window Opacity",
                                "Panel surface opacity (100% = fully opaque; lower reveals wallpaper)",
                                format!("{:.0}%", self.prefs.background_opacity * 100.0),
                                &self.opacity_slider,
                                theme,
                                cx,
                            ))
                            .child(self.slider_row(
                                "Backdrop Blur",
                                "OS compositor blur intensity behind translucent windows",
                                format!("{:.0} px", self.prefs.window_blur_radius),
                                &self.blur_slider,
                                theme,
                                cx,
                            ))
                        },
                    ))
                    .child(self.setting_card(
                        "Focus & Navigation Clarity",
                        "Highlight the active panel cleanly on top of all splitters and tabs.",
                        theme,
                        cx,
                        |card| {
                            card.child(self.slider_row(
                                "Focus Ring Width",
                                "Top-layer active outline width (use arrow keys or drag)",
                                format!("{:.1} px", self.prefs.focus_border_width),
                                &self.focus_width_slider,
                                theme,
                                cx,
                            ))
                            .child(self.toggle_setting_row(
                                "sw-focus-ind",
                                "Active Panel & Tab Focus Indicator",
                                "Draw unobstructed outline around whichever dock panel has focus",
                                self.prefs.show_focus_indicator,
                                theme,
                                cx.listener(|this, checked, _, cx| {
                                    this.prefs.show_focus_indicator = *checked;
                                    this.apply_preferences(cx);
                                }),
                            ))
                            .child(self.toggle_setting_row(
                                "sw-explorer-detailed",
                                "Complete Details Explorer Tree",
                                "Show full Catalog -> Schema -> Tables -> Columns & Indexes hierarchy",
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
                            ))
                        },
                    ))
                    .child(self.setting_card(
                        "Query Limits & Updates",
                        "Safety timeouts, local history size, and automatic release channel settings.",
                        theme,
                        cx,
                        |card| {
                            card.child(self.slider_row(
                                "Query Timeout",
                                "Cancel slow queries automatically after this duration",
                                format!("{} s", self.prefs.query_timeout_secs),
                                &self.timeout_slider,
                                theme,
                                cx,
                            ))
                            .child(self.slider_row(
                                "History Retain Limit",
                                "Maximum recent queries kept for instant search",
                                format!("{} queries", self.prefs.max_history_entries),
                                &self.history_limit_slider,
                                theme,
                                cx,
                            ))
                            .child(self.toggle_setting_row(
                                "sw-auto-updates",
                                "Check for Updates Automatically",
                                "Notify when a newer signed build is published on GitHub",
                                self.prefs.auto_check_updates,
                                theme,
                                cx.listener(|this, checked, _, cx| {
                                    this.prefs.auto_check_updates = *checked;
                                    this.apply_preferences(cx);
                                }),
                            ))
                            .child(self.toggle_setting_row(
                                "sw-beta-updates",
                                "Include Beta Channel Releases",
                                "Receive early beta releases and preview features",
                                self.prefs.include_beta_updates,
                                theme,
                                cx.listener(|this, checked, _, cx| {
                                    this.prefs.include_beta_updates = *checked;
                                    this.apply_preferences(cx);
                                }),
                            ))
                            .child(
                                h_flex().pt_1().justify_end().child(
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
                                ),
                            )
                        },
                    )))
                    .into_any_element(),

                CustomizeTab::DataGrid => {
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
                                        SharedString::from(format!(
                                            "fh-gc-{}-{tok}",
                                            cat.id()
                                        )),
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
                                        .id(SharedString::from(format!(
                                            "gc-{}-{tok}",
                                            cat.id()
                                        )))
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

                        type_rows.push(
                            v_flex()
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
                                                .child(
                                                    h_flex().flex_shrink_0().gap_0p5().children(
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
                                                    ),
                                                )
                                                .child(
                                                    h_flex()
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
                                                        ),
                                                )
                                                .child({
                                                    let init_h = initial_hex.clone();
                                                    Button::new(SharedString::from(format!("gc-pick-{}", cat.id())))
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
                                                        }))
                                                }),
                                        ),
                                )
                                .when(is_color_tray_open, |col| {
                                    col.child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap_1()
                                            .pt_1()
                                            .items_center()
                                            .children(tray_presets),
                                    )
                                })
                                .into_any_element(),
                        );
                    }

                    v_flex()
                        .id("cust-grid-scroll")
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .overflow_scrollbar()
                        .p_0()
                        .pb_2()
                        .gap_0()
                        .child(self.setting_card(
                            "Data Grid Layout & Display",
                            "Control table density, paging size, pinned serial gutter, and NULL styling.",
                            theme,
                            cx,
                            |card| {
                                card.child(self.slider_row(
                                    "Grid Row Height",
                                    "Vertical height of each spreadsheet row in the Data Grid",
                                    format!("{:.0} px", self.prefs.grid_row_height),
                                    &self.row_height_slider,
                                    theme,
                                    cx,
                                ))
                                .child(self.slider_row(
                                    "Page Limit",
                                    "Default rows loaded per table preview or pagination fetch",
                                    format!("{} rows", self.prefs.page_size),
                                    &self.page_size_slider,
                                    theme,
                                    cx,
                                ))
                                .child(self.toggle_setting_row(
                                    "sw-col-types",
                                    "Show Column Types in Header",
                                    "Display SQL/BSON data type badge directly beneath column names",
                                    self.prefs.show_column_types,
                                    theme,
                                    cx.listener(|this, checked, _, cx| {
                                        this.prefs.show_column_types = *checked;
                                        this.apply_preferences(cx);
                                    }),
                                ))
                                .child(self.toggle_setting_row(
                                    "sw-pin-serial",
                                    "Pin Sl. No. (#) Column",
                                    "Keep row numbers frozen with a solid opaque backing while scrolling right",
                                    self.prefs.pin_serial_column,
                                    theme,
                                    cx.listener(|this, checked, _, cx| {
                                        this.prefs.pin_serial_column = *checked;
                                        this.apply_preferences(cx);
                                    }),
                                ))
                                .child(self.toggle_setting_row(
                                    "sw-null-badges",
                                    "NULL Pill Badges",
                                    "Render SQL NULL cells as subtle high-contrast pill tags",
                                    self.prefs.show_null_badges,
                                    theme,
                                    cx.listener(|this, checked, _, cx| {
                                        this.prefs.show_null_badges = *checked;
                                        this.apply_preferences(cx);
                                    }),
                                ))
                            },
                        ))
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap_1p5()
                                .px_3()
                                .pt_2p5()
                                .pb_1p5()
                                .justify_between()
                                .items_center()
                                .border_b_1()
                                .border_color(theme.border.opacity(0.65))
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_size(rems(0.76))
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(theme.text_secondary)
                                                .child("COLUMN TYPE ALIGNMENT & COLORS"),
                                        )
                                        .child(
                                            div()
                                                .text_size(rems(0.74))
                                                .text_color(theme.text_muted)
                                                .child("Pick alignment and expand presets or open custom color picker."),
                                        ),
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
                                ),
                        )
                        .children(type_rows)
                        .into_any_element()
                }

                CustomizeTab::Fonts => v_flex()
                    .id("cust-font-scroll")
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_scrollbar()
                    .p_0()
                    .pb_2()
                    .gap_0()
                    .child(
                        v_flex()
                            .w_full()
                            .px_3()
                            .py_2p5()
                            .gap_1()
                            .border_b_1()
                            .border_color(theme.border.opacity(0.65))
                            .text_xs()
                            .child(
                                div()
                                    .font_family(SharedString::from(self.prefs.ui_font_family.clone()))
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
                                    .font_family(SharedString::from(self.prefs.mono_font_family.clone()))
                                    .text_color(theme.accent)
                                    .truncate()
                                    .child(format!(
                                        "Code/Mono ({}): SELECT id, 'UTF-8 +/- alpha' FROM shifts;",
                                        self.prefs.mono_font_family
                                    )),
                            ),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .px_3()
                            .pt_2p5()
                            .pb_2()
                            .gap_1p5()
                            .border_b_1()
                            .border_color(theme.border.opacity(0.65))
                            .child(
                                div()
                                    .text_size(rems(0.76))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.text_secondary)
                                    .child("BUILT-IN FONTS (PREVIEW & ASSIGN)"),
                            )
                            .child(Input::new(&self.font_filter_input).with_size(in_sz)),
                    )
                    .children(matching_fonts.into_iter().enumerate().map(|(ix, fname)| {
                        let f_ui = fname.clone();
                        let f_mono = fname.clone();
                        let is_mono_built_in = ui_assets::BUNDLED_MONO_FONTS
                            .contains(&fname.as_str());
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
                                    .font_family(SharedString::from(fname.clone()))
                                    .truncate()
                                    .child(preview_sample),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .gap_1()
                                    .child({
                                        let b = Button::new(("set-ui-f", ix))
                                            .compact()
                                            .with_size(btn_sz)
                                            .label("UI");
                                        (if ui_active { b.primary() } else { b.outline() })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.select_ui_font(&f_ui, cx);
                                            }))
                                    })
                                    .when(is_mono_built_in, |row| {
                                        row.child({
                                            let b = Button::new(("set-mo-f", ix))
                                                .compact()
                                                .with_size(btn_sz)
                                                .label("Mono");
                                            (if mono_active { b.primary() } else { b.outline() })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.select_mono_font(&f_mono, cx);
                                                }))
                                        })
                                    }),
                            )
                    }))
                    .into_any_element(),

                CustomizeTab::Shortcuts => self
                    .render_shortcut_editor(theme, "studio-kb", cx)
                    .into_any_element(),

                CustomizeTab::ThemeStudio => v_flex()
                    .id("cust-theme-scroll")
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_scrollbar()
                    .p_0()
                    .pb_2()
                    .gap_0()
                    .child(self.render_theme_gallery_group("DARK & OLED DISPLAYS", &themes, true, theme, window, cx))
                    .child(self.render_theme_gallery_group("LIGHT & DAYLIGHT DISPLAYS", &themes, false, theme, window, cx))
                    .child(
                        v_flex()
                            .w_full()
                            .px_3()
                            .py_2p5()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(rems(0.76))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(theme.text_secondary)
                                    .child("THEME CREATOR STUDIO (LIVE PREVIEW)"),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .child(div().flex_1().child(Input::new(&self.theme_creator.name_input).with_size(in_sz)))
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
                    .into_any_element(),
            })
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
    ) -> impl IntoElement {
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
            .children(categories.into_iter().map(|cat| {
                let items: Vec<_> = SHORTCUT_DESCRIPTORS
                    .iter()
                    .filter(|d| d.category == cat)
                    .collect();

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
                    }))
            }))
    }

}
