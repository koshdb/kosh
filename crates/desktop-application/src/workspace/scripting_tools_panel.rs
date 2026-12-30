use ui_components::Disableable as _;
use gpui::{
    Context,
    InteractiveElement as _, IntoElement,
    ParentElement as _,
    SharedString, Styled as _, Window, div, prelude::FluentBuilder as _, px, rems,
};
use std::path::PathBuf;
use std::time::Duration;
use ui_components::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Input,
    resizable::{resizable_panel, v_resizable},
    scroll::ScrollableElement as _,
    switch::Switch,
    text::TextView,
    v_flex,
};

use crate::crash_diagnostics::{
    DiagnosticSeverity, build_github_issue_url,
    format_crash_report_markdown, record_diag_error,
};
use crate::toast_notifications::{
    ActionToast, ToastLevel, push_action_toast, push_simple_toast,
};
use crate::saved_query_library::AutoFormatMode;
use crate::theme_and_preferences_bridge::{ResolvedKoshTheme, adaptive_control_size, adaptive_input_size, r_xs};
use crate::release_auto_updater::{PostUpdateNotes, ReleaseInfo, UpdateCheck, UpdateStatus};


use super::persistence_helpers::*;
use super::state::*;

use super::KoshWorkspace;

impl KoshWorkspace {
    pub(super) fn render_tools_and_extensions_panel(
        &self,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let exts = self.extensions.loaded_extensions();
        let ext_dir = self.extensions.extensions_dir().display().to_string();
        let btn_sz = adaptive_control_size(&self.prefs);
        let in_sz = adaptive_input_size(&self.prefs);
        let tools_q = self
            .tools_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();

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
                    .pl(cx.theme().panel_grip_inset().max(px(8.)))
                    .gap_1()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .items_center()
                            .child(self.subtab_button("tt-micro", "DB Micro-Tools", self.tools_subtab == ToolsSubTab::MicroTools, cx.listener(|this, _, _, cx| {
                                this.tools_subtab = ToolsSubTab::MicroTools;
                                cx.notify();
                            })))
                            .child(self.subtab_button("tt-rhai", "Extensions & Rhai", self.tools_subtab == ToolsSubTab::RhaiExtensions, cx.listener(|this, _, _, cx| {
                                this.tools_subtab = ToolsSubTab::RhaiExtensions;
                                cx.notify();
                            })))
                            .child(self.subtab_button("tt-diag", "Diagnostics", self.tools_subtab == ToolsSubTab::Diagnostics, cx.listener(|this, _, _, cx| {
                                this.sample_memory();
                                this.tools_subtab = ToolsSubTab::Diagnostics;
                                cx.notify();
                            }))),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .w(px(180.0))
                                    .min_w(px(110.0))
                                    .child(
                                        Input::new(&self.tools_filter_input)
                                            .with_size(btn_sz)
                                            .prefix(
                                                Icon::new(IconName::Search)
                                                    .size(px(12.0))
                                                    .text_color(theme.text_muted),
                                            )
                                            .cleanable(true),
                                    ),
                            )
                            .when(self.tools_subtab == ToolsSubTab::MicroTools, |h| {
                                h.child(
                                    Button::new("tools-find-in-payload")
                                        .ghost()
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Search)
                                        .tooltip("Find inside formatter payload")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.tool_input
                                                .update(cx, |ed, cx| ed.open_search(window, cx));
                                        })),
                                )
                            }),
                    ),
            )
            .child(match self.tools_subtab {
                ToolsSubTab::MicroTools => {
                    let formatted_text = self.tool_input.read(cx).value().to_string();
                    let filtered_preview = if tools_q.is_empty() {
                        formatted_text.clone()
                    } else {
                        let m: Vec<&str> = formatted_text
                            .lines()
                            .filter(|l| ui_components::command_palette::fuzzy_matches(&tools_q, l))
                            .collect();
                        if m.is_empty() {
                            format!("// No lines matching '{}'", tools_q)
                        } else {
                            m.join("\n")
                        }
                    };
                    let status_note = if self.tool_output.is_empty() {
                        format!("Format Mode: {}", self.tool_format_badge)
                    } else {
                        self.tool_output.clone()
                    };
                    let output_md = if formatted_text.trim().is_empty() {
                        "Paste JSON, SQL, URL, Epoch timestamp, or Base64 above to auto-detect and inspect cleanly.".to_string()
                    } else {
                        format!(
                            "**{}**\n\n```\n{}\n```",
                            status_note,
                            filtered_preview
                        )
                    };
                    let input_pane = div()
                        .size_full()
                        .min_h_0()
                        .overflow_hidden()
                        .child(
                            Input::new(&self.tool_input)
                                .appearance(false)
                                .h_full()
                                .bordered(false),
                        );
                    let output_pane = v_flex()
                        .id("micro-tool-output-scroll")
                        .size_full()
                        .min_h_0()
                        .p_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.bg_base)
                        .overflow_scrollbar()
                        .child(
                            TextView::markdown(
                                "micro-tool-output-md",
                                output_md,
                                window,
                                cx,
                            )
                            .selectable(true),
                        );

                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(
                            v_flex()
                                .flex_shrink_0()
                                .gap_1()
                                .px_2()
                                .py_1p5()
                                .border_b_1()
                                .border_color(theme.border)
                                .child(
                                    h_flex()
                                        .w_full()
                                        .flex_wrap()
                                        .gap_1()
                                        .justify_between()
                                        .items_center()
                                        .child(div().min_w_0().flex_1().text_xs().font_family(cx.theme().mono_font_family.clone()).truncate().child(self.tool_uuid.clone()))
                                        .child(
                                            Button::new("tool-new-uuid")
                                                .ghost()
                                                .with_size(btn_sz)
                                                .label("New UUID + Copy")
                                                .on_click(cx.listener(|this, _, _, cx| this.generate_uuid_tool(cx))),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .w_full()
                                        .flex_wrap()
                                        .gap_1()
                                        .justify_between()
                                        .items_center()
                                        .child(div().min_w_0().flex_1().truncate().text_xs().text_color(theme.text_muted).child(format!("Epoch: {} · {}", self.tool_epoch, self.tool_iso)))
                                        .child(
                                            Button::new("tool-now-ts")
                                                .ghost()
                                                .with_size(btn_sz)
                                                .label("Now + Copy")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    let now = chrono::Utc::now();
                                                    this.tool_epoch = now.timestamp().to_string();
                                                    this.tool_iso = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(this.tool_iso.clone()));
                                                    this.status_notice = format!("Copied ISO timestamp: {}", this.tool_iso);
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .flex_wrap()
                                .px_2()
                                .py_1p5()
                                .gap_1()
                                .border_b_1()
                                .border_color(theme.border)
                                .justify_between()
                                .items_center()
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .items_center()
                                        .child(div().text_xs().font_weight(gpui::FontWeight::BOLD).text_color(theme.text_secondary).child("AUTO FORMATTER"))
                                        .child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(r_xs(cx))
                                                .bg(if self.tool_format_ok { theme.accent.opacity(0.18) } else { theme.warning.opacity(0.18) })
                                                .text_size(rems(0.72))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(if self.tool_format_ok { theme.selection_border } else { theme.warning })
                                                .child(self.tool_format_badge.clone()),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .flex_wrap()
                                        .gap_1()
                                        .items_center()
                                        .child(
                                            Button::new("tool-fmt-auto")
                                                .with_size(btn_sz)
                                                .label("Auto Format")
                                                .map(|b| if self.tool_format_mode == AutoFormatMode::Auto { b.primary() } else { b.ghost() })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.run_tool_formatter(AutoFormatMode::Auto, window, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("tool-fmt-json")
                                                .with_size(btn_sz)
                                                .label("JSON")
                                                .map(|b| if self.tool_format_mode == AutoFormatMode::Json { b.primary() } else { b.ghost() })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.run_tool_formatter(AutoFormatMode::Json, window, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("tool-fmt-sql")
                                                .with_size(btn_sz)
                                                .label("SQL")
                                                .map(|b| if self.tool_format_mode == AutoFormatMode::Sql { b.primary() } else { b.ghost() })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.run_tool_formatter(AutoFormatMode::Sql, window, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("tool-fmt-min")
                                                .with_size(btn_sz)
                                                .label("Minify")
                                                .map(|b| if self.tool_format_mode == AutoFormatMode::Minify { b.primary() } else { b.ghost() })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.run_tool_formatter(AutoFormatMode::Minify, window, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("tool-fmt-copy")
                                                .ghost()
                                                .with_size(btn_sz)
                                                .icon(IconName::Copy)
                                                .tooltip("Copy formatted output")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    let txt = this.tool_input.read(cx).value().to_string();
                                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(txt));
                                                    this.status_notice = "Copied formatted payload to clipboard.".to_string();
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("tool-fmt-console")
                                                .ghost()
                                                .with_size(btn_sz)
                                                .label("To Console")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    let txt = this.tool_input.read(cx).value().to_string();
                                                    this.insert_snippet_into_active(&txt, window, cx);
                                                })),
                                        ),
                                ),
                        )
                        .child(
                            div().flex_1().min_h_0().w_full().child(
                                v_resizable("micro-tools-split")
                                    .child(
                                        resizable_panel()
                                            .size(px(170.0))
                                            .size_range(px(80.0)..px(480.0))
                                            .child(input_pane),
                                    )
                                    .child(
                                        resizable_panel()
                                            .size(px(280.0))
                                            .size_range(px(90.0)..px(800.0))
                                            .child(output_pane),
                                    ),
                            ),
                        )
                        .into_any_element()
                }

                ToolsSubTab::RhaiExtensions => v_flex()
                    .id("ext-scroll")
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .pb_2()
                    .overflow_scrollbar()
                    .child(
                        h_flex()
                            .px_2()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .justify_between()
                            .items_center()
                            .child(div().text_xs().font_weight(gpui::FontWeight::BOLD).text_color(theme.text_secondary).child("EXTENSIONS & DRIVERS"))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(
                                        Button::new("ext-open-dir")
                                            .ghost()
                                            .with_size(btn_sz)
                                            .label("Open Folder")
                                            .on_click(cx.listener(|this, _, _, _| {
                                                open_path_in_os(this.extensions.extensions_dir());
                                            })),
                                    )
                                    .child(
                                        Button::new("ext-reload")
                                            .ghost()
                                            .with_size(btn_sz)
                                            .label("Reload")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                if let Err(error) = this.extensions.reload_all() {
                                                    this.status_notice = format!("Could not reload extensions. {error:#}");
                                                    cx.notify();
                                                    return;
                                                }
                                                this.refresh_extension_views(cx);
                                                this.sync_completion_context();
                                                this.apply_preferences(cx);
                                                let _ = window;
                                                this.status_notice = this.extensions.load_issue()
                                                    .unwrap_or_else(|| "Reloaded extensions.".into());
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .child(div().px_2().py_1().border_b_1().border_color(theme.border).text_xs().text_color(theme.text_muted).child(format!("Dir: {ext_dir}")))
                    .child(
                        v_flex()
                            .p_2()
                            .gap_1p5()
                            .border_b_1()
                            .border_color(theme.border)
                            .bg(theme.bg_surface)
                            .child(div().text_xs().font_weight(gpui::FontWeight::BOLD).text_color(theme.text_secondary).child("CREATE OR INSTALL NATIVE EXTENSION"))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(div().flex_1().child(Input::new(&self.ext_create_name_input).with_size(in_sz)))
                                    .child(
                                        Button::new("ext-create-btn")
                                            .primary()
                                            .with_size(btn_sz)
                                            .icon(IconName::Plus)
                                            .label("Create Starter")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.create_new_extension_from_input(window, cx);
                                            })),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(div().flex_1().child(Input::new(&self.ext_install_source_input).with_size(in_sz)))
                                    .child(
                                        Button::new("ext-install-btn")
                                            .outline()
                                            .with_size(btn_sz)
                                            .label("Install URL / Path")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.install_extension_from_input(window, cx);
                                            })),
                                    ),
                            )
                            .child(div().text_xs().text_color(theme.text_muted).child("GitHub accepts themes and snippets. Only install scripts or native drivers from local folders you trust.")),
                    )
                    .children(
                        exts.into_iter()
                            .filter(|ext| {
                                tools_q.is_empty()
                                    || ui_components::command_palette::fuzzy_matches(
                                        &tools_q,
                                        &ext.manifest.name,
                                    )
                                    || ui_components::command_palette::fuzzy_matches(
                                        &tools_q,
                                        &ext.manifest.description,
                                    )
                                    || ui_components::command_palette::fuzzy_matches(
                                        &tools_q,
                                        &ext.manifest.id,
                                    )
                            })
                            .map(|ext| {
                        let id = ext.manifest.id.clone();
                        let id_rm = id.clone();
                        let enabled = ext.manifest.enabled;
                        v_flex()
                            .px_2()
                            .py_1()
                            .gap_0p5()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(div().text_xs().font_weight(gpui::FontWeight::SEMIBOLD).child(format!("{} v{}", ext.manifest.name, ext.manifest.version)))
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .items_center()
                                            .child(
                                                Button::new(SharedString::from(format!("ext-rm-{id_rm}")))
                                                    .ghost()
                                                    .with_size(btn_sz)
                                                    .label("Remove")
                                                    .disabled(ext.is_builtin)
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if !this.may_toggle(&id_rm, false, cx) { return; }
                                                        if let Err(error) = this.extensions.remove_extension(&id_rm) {
                                                            this.status_notice = format!("Could not remove extension. {error:#}");
                                                            cx.notify();
                                                            return;
                                                        }
                                                        this.refresh_extension_views(cx);
                                                        this.sync_completion_context();
                                                        this.apply_preferences(cx);
                                                        this.status_notice = "Removed extension.".to_string();
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(Switch::new(SharedString::from(format!("ext-sw-{id}"))).with_size(in_sz).checked(enabled).on_click(cx.listener(move |this, val, _, cx| {
                                                if !this.may_toggle(&id, *val, cx) {return;}
                                                if let Err(error) = this.extensions.set_extension_enabled(&id, *val) {
                                                    this.status_notice = format!("Could not change extension. {error:#}");
                                                    cx.notify();
                                                    return;
                                                }
                                                this.refresh_extension_views(cx);
                                                this.sync_completion_context();
                                                this.apply_preferences(cx);
                                                cx.notify();
                                            }))),
                                    ),
                            )
                            .child(div().text_xs().text_color(theme.text_muted).child(ext.manifest.description))
                            .when(enabled && ext.status != "Active", |column| {
                                column.child(div().text_xs().text_color(theme.danger).child(ext.status))
                            })
                    }))
                    .child(
                        h_flex()
                            .px_2()
                            .py_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .justify_between()
                            .items_center()
                            .child(div().text_xs().font_weight(gpui::FontWeight::BOLD).text_color(theme.text_secondary).child("RHAI RUNTIME CONSOLE"))
                            .child(
                                Button::new("run-rhai-btn")
                                    .primary()
                                    .with_size(btn_sz)
                                    .label("Run Rhai")
                                    .on_click(cx.listener(|this, _, _, cx| this.run_script_console(cx))),
                            ),
                    )
                    .child(
                        div()
                            .h(px(280.0))
                            .w_full()
                            .child(
                                v_resizable("rhai-console-split")
                                    .child(
                                        resizable_panel()
                                            .size(px(160.0))
                                            .size_range(px(72.0)..px(400.0))
                                            .child(
                                                Input::new(&self.script_console_input)
                                                    .appearance(false)
                                                    .h_full()
                                                    .bordered(false),
                                            ),
                                    )
                                    .child(
                                        resizable_panel()
                                            .size(px(120.0))
                                            .size_range(px(64.0)..px(400.0))
                                            .child(
                                                div()
                                                    .id("rhai-output-scroll")
                                                    .size_full()
                                                    .min_h_0()
                                                    .px_2()
                                                    .py_1p5()
                                                    .border_t_1()
                                                    .border_color(theme.border)
                                                    .bg(theme.bg_base)
                                                    .overflow_scrollbar()
                                                    .child(
                                                        TextView::markdown(
                                                            "rhai-output-md",
                                                            format!("```\n{}\n```", self.script_output_log),
                                                            window,
                                                            cx,
                                                        )
                                                        .selectable(true),
                                                    ),
                                            ),
                                    ),
                            ),
                    )
                    .into_any_element(),

                ToolsSubTab::Diagnostics => self.render_diagnostics_subtab(theme, window, cx).into_any_element(),
            })
    }

    pub(super) fn adjust_ui_zoom(&mut self, delta: f32, window: &mut Window, cx: &mut Context<Self>) {
        let next = (self.prefs.ui_scale + delta).clamp(0.85, 1.5);
        self.prefs.ui_scale = (next * 20.0).round() / 20.0;
        let scaled = self.prefs.ui_scale;
        self.ui_scale_slider
            .update(cx, |s, cx| s.set_value(scaled, window, cx));
        self.apply_preferences(cx);
        self.status_notice = format!("UI scale set to {:.0}%", scaled * 100.0);
        cx.notify();
    }

    pub(super) fn open_release_notes_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.capture_previous_focus(window, cx);
        let ver = self
            .available_release
            .as_ref()
            .map(|r| r.version.clone())
            .unwrap_or_else(|| self.updater.current_version().to_string());
        let html_url = self
            .available_release
            .as_ref()
            .map(|r| r.html_url.clone())
            .unwrap_or_else(|| format!("https://github.com/koshdb/kosh/releases/tag/v{ver}"));
        let release_notes = self
            .available_release
            .as_ref()
            .map(|r| r.release_notes.clone())
            .unwrap_or_else(|| crate::release_auto_updater::default_release_notes(&ver));
        self.post_update_notes_modal = Some(PostUpdateNotes {
            version: ver,
            previous_version: None,
            html_url,
            release_notes,
        });
        self.focus_handle.focus(window);
        cx.notify();
    }

    pub(super) fn schedule_background_update_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let updater = self.updater.clone();
        let manager = self.manager.clone();
        self.spawn_workspace_task(window, cx, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(2))
                .await;
            let Ok(Some((include_beta, interval_hours))) = this.update_in(cx, |this, _, _| {
                this.prefs.auto_check_updates.then_some((
                    this.prefs.include_beta_updates,
                    this.prefs.update_interval_hours,
                ))
            }) else {
                return;
            };
            if !matches!(updater.begin_check(UpdateCheck::OnLaunch { interval_hours }), Ok(true)) {
                return;
            }
            // Release startup font-discovery, shader-compile, and initial schema-load allocator pages.
            super::persistence_helpers::trim_allocator_caches();
            let upd = updater.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                upd.check_for_updates(include_beta).await
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Ok(Some(rel)) = res {
                    this.available_release = Some(rel.clone());
                    this.status_notice = format!(
                        "Update v{} available (click version badge in status bar)",
                        rel.version
                    );
                    let ws_ent = cx.entity().clone();
                    push_action_toast(
                        ActionToast {
                            id: "update-avail",
                            level: ToastLevel::Info,
                            title: "Update Available",
                            message: format!("Kosh v{} is ready to download and install.", rel.version),
                            action_label: "Open Updater",
                        },
                        move |window, cx| {
                            ws_ent.update(cx, |this, cx| {
                                this.show_updates_modal = true;
                                this.focus_handle.focus(window);
                                cx.notify();
                            });
                        },
                        window,
                        cx,
                    );
                }
                super::persistence_helpers::trim_allocator_caches();
                this.sample_memory();
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn trigger_update_check(
        &mut self,
        silent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let check = if silent {
            UpdateCheck::OnLaunch { interval_hours: self.prefs.update_interval_hours }
        } else {
            UpdateCheck::Manual
        };
        match self.updater.begin_check(check) {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                self.status_notice = error.to_string();
                self.updater.set_status(UpdateStatus::Errored { message: error.to_string() });
                cx.notify();
                return;
            }
        }
        let include_beta = self.prefs.include_beta_updates;
        let updater = self.updater.clone();
        let manager = self.manager.clone();
        if !silent {
            self.status_notice = "Checking GitHub Releases for updates...".to_string();
        }
        self.spawn_workspace_task(window, cx, async move |this, cx| {
            let upd = updater.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                upd.check_for_updates(include_beta).await
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(Some(rel)) => {
                        this.available_release = Some(rel.clone());
                        this.status_notice = format!("Update available: Kosh v{}", rel.version);
                        let ws_ent = cx.entity().clone();
                        push_action_toast(
                            ActionToast {
                                id: "update-avail",
                                level: ToastLevel::Info,
                                title: "Update Available",
                                message: format!("Kosh v{} is ready to download and install.", rel.version),
                                action_label: "Open Updater",
                            },
                            move |window, cx| {
                                ws_ent.update(cx, |this, cx| {
                                    this.show_updates_modal = true;
                                    this.focus_handle.focus(window);
                                    cx.notify();
                                });
                            },
                            window,
                            cx,
                        );
                    }
                    Ok(None) => {
                        this.available_release = None;
                        if !silent {
                            this.status_notice = format!(
                                "Kosh v{} is up to date.",
                                this.updater.current_version()
                            );
                        }
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        this.updater.set_status(UpdateStatus::Errored { message: msg.clone() });
                        record_diag_error("updater", format!("Update check failed: {msg}"), None);
                        if !silent {
                            this.status_notice = format!("Update check failed: {msg}");
                            push_simple_toast(
                                "update-err",
                                ToastLevel::Warning,
                                "Update Check Failed",
                                msg,
                                window,
                                cx,
                            );
                        }
                    }
                }
                super::persistence_helpers::trim_allocator_caches();
                this.sample_memory();
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn trigger_update_download_install(
        &mut self,
        info: ReleaseInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let updater = self.updater.clone();
        let manager = self.manager.clone();
        self.status_notice = format!("Downloading Kosh v{}...", info.version);
        cx.notify();

        // Redraw on progress events, coalescing updates while the window is busy.
        let (mut progress, mut changes) = futures::channel::mpsc::channel::<()>(1);
        self.spawn_workspace_task(window, cx, async move |this, cx| {
            use futures::StreamExt as _;
            while changes.next().await.is_some() {
                if this.update_in(cx, |_, _, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }).detach();

        self.spawn_workspace_task(window, cx, async move |this, cx| {
            let upd = updater.clone();
            let rel = info.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                upd.download_and_install(&rel, |_| {
                    let _ = progress.try_send(());
                }).await
            })
            .await;

            let _ = this.update_in(cx, |this, _window, cx| {
                match res {
                    Ok(UpdateStatus::ReadyToRestart {
                        version,
                        auto_relaunched,
                        staged_path,
                        ..
                    }) => {
                        if auto_relaunched {
                            this.status_notice = format!("Applying v{version} & relaunching...");
                            this.diagnostics.clear_running_marker();
                            cx.quit();
                        } else {
                            this.status_notice =
                                format!("Verified v{version} ready at {staged_path}");
                            this.show_updates_modal = true;
                        }
                    }
                    Ok(other) => {
                        this.status_notice = other.short_label();
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        this.updater
                            .set_status(UpdateStatus::Errored { message: msg.clone() });
                        record_diag_error("updater", format!("Update download failed: {msg}"), None);
                        this.status_notice = format!("Update failed: {msg}");
                    }
                }
                super::persistence_helpers::trim_allocator_caches();
                this.sample_memory();
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn create_new_extension_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.ext_create_name_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.status_notice = "Enter a name before creating a new extension.".to_string();
            cx.notify();
            return;
        }
        let slug: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let id = format!("user.{}", slug.trim_matches('-'));
        match self.extensions.create_extension_scaffold(
            &id,
            &name,
            "Kosh User",
            extension_runtime::ExtensionKind::RustScript,
        ) {
            Ok(dir) => {
                self.ext_create_name_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                self.sync_completion_context();
                self.apply_preferences(cx);
                open_path_in_os(&dir);
                self.status_notice = format!("Created & opened extension at {}", dir.display());
            }
            Err(err) => {
                self.status_notice = format!("Failed creating extension: {err:#}");
            }
        }
        cx.notify();
    }

    pub(super) fn install_extension_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self
            .ext_install_source_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if raw.is_empty() {
            self.status_notice =
                "Enter a GitHub repository URL or local folder containing extension.toml.".to_string();
            cx.notify();
            return;
        }

        let local_path = PathBuf::from(&raw);
        if local_path.exists() && local_path.is_dir() {
            match self.extensions.install_extension_from_folder(&local_path) {
                Ok(m) => {
                    self.ext_install_source_input
                        .update(cx, |i, cx| i.set_value("", window, cx));
                    self.refresh_extension_views(cx);
                    self.sync_completion_context();
                    self.apply_preferences(cx);
                    self.status_notice = format!("Installed extension: {} v{}", m.name, m.version);
                    if m.enabled && m.theme_file.is_some() && !self.has_modal_open() {
                        self.choose_installed_theme(&m.id, window, cx);
                    }
                }
                Err(err) => {
                    self.status_notice = format!("Extension install failed: {err:#}");
                }
            }
            cx.notify();
            return;
        }

        let ext_host = self.extensions.clone();
        let manager = self.manager.clone();
        let src = raw.clone();
        self.status_notice = format!("Downloading extension from {src}...");
        cx.notify();

        self.spawn_workspace_task(window, cx, async move |this, cx| {
            let host = ext_host.clone();
            let res = run_on_tokio(manager.runtime(), async move {
                crate::extension_archive::install(&src, &host).await
            })
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                match res {
                    Ok(m) => {
                        this.ext_install_source_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        this.refresh_extension_views(cx);
                        this.sync_completion_context();
                        this.apply_preferences(cx);
                        this.status_notice =
                            format!("Installed extension: {} v{}", m.name, m.version);
                        if m.enabled && m.theme_file.is_some() && !this.has_modal_open() {
                            this.choose_installed_theme(&m.id, window, cx);
                        }
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        record_diag_error("extension", format!("Install failed. {msg}"), None);
                        this.status_notice = format!("Extension install failed: {msg}");
                    }
                }
                super::persistence_helpers::trim_allocator_caches();
                this.sample_memory();
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_diagnostics_subtab(
        &self,
        theme: &ResolvedKoshTheme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let events = self.diagnostics.recent_events();
        let crashes = self.diagnostics.list_crash_reports();
        let diag_dir = self.diagnostics.root_dir().display().to_string();
        let btn_sz = adaptive_control_size(&self.prefs);
        let tools_q = self
            .tools_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let filtered_crashes: Vec<_> = crashes
            .iter()
            .enumerate()
            .filter(|(_, rep)| {
                tools_q.is_empty()
                    || ui_components::command_palette::fuzzy_matches(&tools_q, &rep.message)
                    || ui_components::command_palette::fuzzy_matches(&tools_q, &rep.panic_location)
            })
            .collect();
        let filtered_events: Vec<_> = events
            .into_iter()
            .filter(|ev| {
                tools_q.is_empty()
                    || ui_components::command_palette::fuzzy_matches(&tools_q, &ev.summary)
                    || ui_components::command_palette::fuzzy_matches(&tools_q, &ev.category)
                    || ui_components::command_palette::fuzzy_matches(&tools_q, ev.severity.badge())
            })
            .collect();

        v_flex()
            .id("diag-scroll")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .pb_2()
            .overflow_scrollbar()
            .child(
                div().px_2().py_1().text_xs().text_color(theme.text_muted)
                    .child(self.memory.detail()),
            )
            .child(
                h_flex()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.text_secondary)
                            .child("DIAGNOSTICS & CRASH REPORTS"),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("diag-open-dir")
                                    .ghost()
                                    .with_size(btn_sz)
                                    .label("Open Folder")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        open_path_in_os(this.diagnostics.root_dir());
                                    })),
                            )
                            .child(
                                Button::new("diag-copy-rep")
                                    .outline()
                                    .with_size(btn_sz)
                                    .label("Copy diagnostics")
                                    .tooltip("Includes recent events and memory totals. Review before sharing.")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let rep = this
                                            .diagnostics
                                            .export_current_diagnostics_report("Diagnostics Snapshot");
                                        this.sample_memory();
                                        let md = format!("{}\n{}\n", format_crash_report_markdown(&rep), this.memory.detail());
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(md));
                                        this.status_notice =
                                            "Copied diagnostics and recent events. Review before sharing."
                                                .to_string();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("diag-gh-issue")
                                    .primary()
                                    .with_size(btn_sz)
                                    .label("GitHub draft")
                                    .tooltip("Opens a draft with only the app version and platform")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        open_url_in_os(&build_github_issue_url());
                                        this.status_notice =
                                            "Opened GitHub draft. Diagnostics stayed local."
                                                .to_string();
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(format!("Logs: {diag_dir}")),
            )
            .when(!filtered_crashes.is_empty(), |col| {
                let crash_cnt = filtered_crashes.len();
                col.child(
                    div()
                        .px_2()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .text_xs()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme.danger)
                        .child(format!("Recent reports · showing {} of {crash_cnt}", crash_cnt.min(6))),
                )
                .children(filtered_crashes.into_iter().take(6).map(|(ix, rep)| {
                    let (message, location) = (rep.message.clone(), rep.panic_location.clone());
                    let timestamp = rep.timestamp_utc.clone();
                    let reports = crashes.clone();
                    h_flex()
                        .id(("diag-crash-row", ix))
                        .px_2()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.danger)
                                        .truncate()
                                        .child(message),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.text_muted)
                                        .truncate()
                                        .child(format!("{timestamp} · {location}")),
                                ),
                        )
                        .child(
                            Button::new(SharedString::from(format!("diag-view-crash-{ix}")))
                                .outline()
                                .with_size(btn_sz)
                                .label("Inspect")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(report) = reports.get(ix).and_then(|r| r.open())
                                    {
                                        this.capture_previous_focus(window, cx);
                                        this.crash_report_modal = Some(report);
                                        this.focus_handle.focus(window);
                                    } else {
                                        this.status_notice = "Report unavailable. Check the diagnostics folder.".into();
                                    }
                                    cx.notify();
                                })),
                        )
                }))
            })
            .child(
                div()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.text_secondary)
                    .child("RECENT SESSION EVENTS & ERRORS"),
            )
            .children(filtered_events.into_iter().take(40).enumerate().map(|(ev_ix, ev)| {
                let sev_col = match ev.severity {
                    DiagnosticSeverity::Panic | DiagnosticSeverity::Error => theme.danger,
                    DiagnosticSeverity::Warn => theme.warning,
                    DiagnosticSeverity::Info => theme.text_muted,
                };
                v_flex()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(sev_col)
                                    .child(format!("[{}][{}]", ev.severity.badge(), ev.category)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.text_primary)
                                    .child(ev.summary.clone()),
                            )
                            .child({
                                let summary_cp = ev.summary.clone();
                                Button::new(SharedString::from(format!("diag-cp-{ev_ix}")))
                                    .ghost()
                                    .compact()
                                    .with_size(btn_sz)
                                    .icon(IconName::Copy)
                                    .tooltip("Copy event text")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            summary_cp.clone(),
                                        ));
                                        this.status_notice =
                                            "Copied diagnostic event to clipboard.".to_string();
                                        cx.notify();
                                    }))
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child(format!("{} · thread {}", ev.timestamp_utc, ev.thread)),
                    )
            }))
    }

}
