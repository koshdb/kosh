use super::*;

const ZOOMS: &[u16] = &[
    5, 10, 15, 25, 33, 50, 67, 75, 90, 100, 125, 150, 200, 300, 400, 600, 800, 1200, 1600,
];

#[derive(Clone, Copy)]
enum Zoom {
    Out,
    Fit,
    In,
    Original,
}

impl Browser {
    fn zoom(&mut self, action: Zoom) {
        let Some(Preview::Image(raster)) = &self.preview else {
            return;
        };
        let size = self.pan.bounds().size;
        let fit = (f32::from(size.width) / raster.width as f32)
            .min(f32::from(size.height) / raster.height as f32);
        let current = self.zoom.unwrap_or((fit * 100.).round() as u16);
        self.zoom = match action {
            Zoom::Fit => None,
            Zoom::Original => Some(100),
            Zoom::In => ZOOMS.iter().copied().find(|&n| n > current).or(self.zoom),
            Zoom::Out => ZOOMS
                .iter()
                .copied()
                .rev()
                .find(|&n| n < current)
                .or(self.zoom),
        };
        let previous = self.pan.offset();
        let center = |length: f32, extent: gpui::Pixels, offset: gpui::Pixels| {
            let viewport = f32::from(extent);
            let before = length * f32::from(current) / 100.;
            let after = length * f32::from(self.zoom.unwrap_or(0)) / 100.;
            let position = if before <= viewport {
                0.5
            } else {
                (viewport / 2. - f32::from(offset)) / before
            };
            px((viewport / 2. - position * after).clamp((viewport - after).min(0.), 0.))
        };
        self.pan.set_offset(gpui::point(
            center(raster.width as f32, size.width, previous.x),
            center(raster.height as f32, size.height, previous.y),
        ));
    }
}

impl KoshWorkspace {
    fn zoom_file(&mut self, action: Zoom, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(browser) = &mut self.files {
            browser.zoom(action);
        }
        self.file_focus.focus(window);
        self.refresh_files(cx);
    }

    fn pdf_page(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.files.as_mut().filter(|b| !b.busy) else {
            return;
        };
        let Some(Preview::Image(raster)) = &b.preview else {
            return;
        };
        let Some(doc) = &raster.document else { return };
        if index >= doc.count || doc.index == index {
            return;
        }
        self.file_focus.focus(window);
        b.busy = true;
        b.error = None;
        let request = Arc::downgrade(&b.request);
        let source = doc.source.clone();
        let manager = self.manager.clone();
        self.spawn_workspace_task(window, cx, async move |this, cx| {
            let result = run_on_tokio(manager.runtime(), async move {
                tokio::task::spawn_blocking(move || document::render(source, index)).await?
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(b) = this
                    .files
                    .as_mut()
                    .filter(|b| request.ptr_eq(&Arc::downgrade(&b.request)))
                else {
                    return;
                };
                b.busy = false;
                match result {
                    Ok(next) => {
                        if let Some(Preview::Image(previous)) =
                            b.preview.replace(Preview::Image(next))
                        {
                            cx.drop_image(previous.image, Some(window));
                        }
                        b.pan.set_offset(Point::default());
                    }
                    Err(error) => b.error = Some(format!("Page {}: {error}", index + 1)),
                }
                this.refresh_files(cx);
            });
        })
        .detach();
        self.refresh_files(cx);
    }

    pub(super) fn viewer_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(b) = &self.files else {
            return false;
        };
        let Some(Preview::Image(raster)) = &b.preview else {
            return match &b.preview {
                Some(Preview::Player(viewer)) => viewer.update(cx, |v, cx| v.key(key, cx)),
                _ => false,
            };
        };
        match key {
            "+" | "=" => self.zoom_file(Zoom::In, window, cx),
            "-" => self.zoom_file(Zoom::Out, window, cx),
            "0" => self.zoom_file(Zoom::Fit, window, cx),
            "1" => self.zoom_file(Zoom::Original, window, cx),
            "up" | "down" | "left" | "right"
                if matches!(key, "up" | "down") || b.pan.max_offset().width > px(0.) =>
            {
                let mut offset = b.pan.offset();
                match key {
                    "up" => offset.y += px(64.),
                    "down" => offset.y -= px(64.),
                    "left" => offset.x += px(64.),
                    _ => offset.x -= px(64.),
                }
                b.pan.set_offset(offset);
                self.refresh_files(cx);
            }
            _ => {
                let Some(doc) = &raster.document else {
                    return false;
                };
                let index = match key {
                    "left" | "pageup" => doc.index.saturating_sub(1),
                    "right" | "pagedown" => doc.index + 1,
                    "home" => 0,
                    "end" => doc.count.saturating_sub(1),
                    _ => return false,
                };
                self.pdf_page(index, window, cx);
            }
        }
        true
    }

    pub(super) fn raster_view(
        &self,
        b: &Browser,
        raster: &Raster,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut controls = h_flex()
            .id("file-view-controls")
            .w_full()
            .flex_none()
            .px_1()
            .py_0p5()
            .gap_1()
            .border_t_1()
            .border_color(self.theme.border)
            .bg(self.theme.bg_header)
            .text_xs()
            .overflow_x_scroll();
        if let Some(doc) = &raster.document {
            let index = doc.index;
            controls = controls
                .child(
                    Button::new("previous-page")
                        .compact()
                        .ghost()
                        .icon(IconName::ChevronLeft)
                        .tooltip("Previous page • Page Up")
                        .disabled(b.busy || index == 0)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.pdf_page(index.saturating_sub(1), window, cx)
                        })),
                )
                .child(if b.busy {
                    "Loading…".into()
                } else {
                    format!("{} / {}", index + 1, doc.count)
                })
                .child(
                    Button::new("next-page")
                        .compact()
                        .ghost()
                        .icon(IconName::ChevronRight)
                        .tooltip("Next page • Page Down")
                        .disabled(b.busy || index + 1 >= doc.count)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.pdf_page(index + 1, window, cx)
                        })),
                );
        } else {
            controls = controls.child(
                div()
                    .text_color(self.theme.text_secondary)
                    .child(format!("{} × {}", raster.width, raster.height)),
            );
        }
        controls = controls
            .child(div().flex_1())
            .child(
                Button::new("zoom-out")
                    .compact()
                    .ghost()
                    .icon(IconName::Minus)
                    .tooltip("Zoom out • −")
                    .disabled(b.zoom == ZOOMS.first().copied())
                    .on_click(cx.listener(|this, _, w, cx| this.zoom_file(Zoom::Out, w, cx))),
            )
            .child(
                Button::new("zoom-fit")
                    .compact()
                    .ghost()
                    .label(
                        b.zoom
                            .map_or_else(|| "Fit".to_string(), |n| format!("{n}%")),
                    )
                    .tooltip(if b.zoom.is_some() {
                        "Fit to panel • 0"
                    } else {
                        "Actual size • 1"
                    })
                    .on_click(cx.listener({
                        let action = if b.zoom.is_some() {
                            Zoom::Fit
                        } else {
                            Zoom::Original
                        };
                        move |this, _, w, cx| this.zoom_file(action, w, cx)
                    })),
            )
            .child(
                Button::new("zoom-in")
                    .compact()
                    .ghost()
                    .icon(IconName::Plus)
                    .tooltip("Zoom in • +")
                    .disabled(b.zoom == ZOOMS.last().copied())
                    .on_click(cx.listener(|this, _, w, cx| this.zoom_file(Zoom::In, w, cx))),
            );
        let size = b.zoom.map(|zoom| {
            let factor = f32::from(zoom) / 100.;
            gpui::size(
                px(raster.width as f32 * factor),
                px(raster.height as f32 * factor),
            )
        });
        // The surrounding canvas must fill the viewport for centering. The
        // raster itself can be much smaller than the viewport when zoomed out.
        let image = gpui::img(raster.image.clone())
            .flex_none()
            .map(|image| match size {
                None => image.size_full(),
                Some(size) => image.w(size.width).h(size.height),
            });
        let canvas = div()
            .id("file-view-canvas")
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .track_scroll(&b.pan)
            .child(
                div()
                    .flex()
                    .min_w_full()
                    .min_h_full()
                    .items_center()
                    .justify_center()
                    .map(|d| match size {
                        None => d.size_full(),
                        Some(size) => d.w(size.width).h(size.height),
                    })
                    .child(image),
            );
        v_flex()
            .flex_1()
            .w_full()
            .min_h_0()
            .child(canvas)
            .when_some(b.error.as_ref(), |body, err| {
                body.child(div().px_2().text_xs().child(err.clone()))
            })
            .child(controls)
    }
}
