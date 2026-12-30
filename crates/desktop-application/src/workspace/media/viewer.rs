use super::Player;
use crate::workspace::*;
use std::time::Instant;
use ui_components::slider::Slider;

#[cfg(target_os = "macos")]
#[path = "apple.rs"]
mod native;
#[cfg(not(target_os = "macos"))]
#[path = "mpv.rs"]
mod native;

#[derive(Default)]
struct Position {
    seconds: f64,
    duration: f64,
    ended: bool,
    buffering: bool,
}

impl Position {
    fn reached(&self, target: f64) -> bool {
        // A paused audio sink can report its buffered position up to
        // one audio period behind the requested presentation time.
        !self.buffering
            && ((self.seconds - target).abs() < 0.25
                || (self.ended && target >= self.duration - 0.1))
    }
}

fn clock(seconds: f64) -> String {
    let s = seconds as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Isolate video frame invalidations from the workbench and its data grids.
pub(in crate::workspace) struct Viewer {
    player: Option<Player>,
    backend: Option<native::Backend>,
    error: Option<String>,
    video: bool,
    playing: bool,
    muted: bool,
    position: Position,
    slider: Entity<SliderState>,
    seek_after: Option<Instant>,
    paused_seek: Option<f64>,
    ticking: bool,
    settle_until: Instant,
    waiting_since: Option<Instant>,
}

impl Viewer {
    pub(in crate::workspace) fn new(mut player: Player, cx: &mut Context<Self>) -> Self {
        let video = player.kind.starts_with("video/");
        let slider = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.0001));
        cx.subscribe(&slider, |this, _, event, cx| {
            let SliderEvent::Change(value) = event;
            this.seek(f64::from(value.start()) * this.position.duration, cx);
        })
        .detach();
        if let Some(finished) = player.completion() {
            cx.spawn(async move |this, cx| {
                let _ = finished.await;
                let _ = this.update(cx, |view, cx| view.stop(cx));
            })
            .detach();
        }
        let (backend, error) =
            match native::Backend::new(&format!("{}/content", player.url()), player.kind) {
                Ok(backend) => (Some(backend), None),
                Err(e) => (None, Some(e.to_string())),
            };
        let mut view = Self {
            player: Some(player),
            backend,
            error,
            video,
            playing: false,
            muted: false,
            position: Position {
                buffering: true,
                ..Default::default()
            },
            slider,
            seek_after: None,
            paused_seek: None,
            ticking: false,
            settle_until: Instant::now(),
            waiting_since: None,
        };
        view.schedule(cx);
        view
    }

    pub(in crate::workspace) fn stop(&mut self, cx: &mut Context<Self>) {
        #[cfg(not(target_os = "macos"))]
        if let Some(frame) = self
            .backend
            .as_mut()
            .and_then(|backend| backend.image.take())
        {
            cx.defer(move |cx| cx.drop_image(frame, None));
        }
        // Close loopback sockets first so decoder shutdown cannot wait on S3.
        self.player = None;
        self.backend = None;
        self.playing = false;
        cx.notify();
    }

    // A single timer while loading, playing or completing a seek. A paused
    // player does no periodic work. No strong entity is held across a tick.
    fn schedule(&mut self, cx: &mut Context<Self>) {
        self.settle_until = Instant::now() + Duration::from_millis(600);
        if self.ticking || self.backend.is_none() {
            return;
        }
        self.ticking = true;
        let video = self.video;
        cx.spawn(async move |this, cx| {
            let mut interval = Duration::from_millis(30);
            loop {
                cx.background_executor().timer(interval).await;
                let Ok(Some(buffering)) = this.update(cx, |this, cx| this.tick(cx)) else {
                    break;
                };
                interval = Duration::from_millis(if buffering {
                    150
                } else if video {
                    33
                } else {
                    250
                });
            }
        })
        .detach();
    }

    fn tick(&mut self, cx: &mut Context<Self>) -> Option<bool> {
        let backend = self.backend.as_mut()?;
        let now = Instant::now();
        if let Some(deadline) = self.seek_after {
            // Coalesce drag events before issuing network range requests.
            if now >= deadline {
                backend.seek(self.position.seconds);
                self.seek_after = None;
                self.paused_seek = (!self.playing).then_some(self.position.seconds);
                self.waiting_since = None;
                self.settle_until = now + Duration::from_millis(600);
            }
            return Some(false);
        }
        #[cfg(not(target_os = "macos"))]
        let old_frame = backend.image.clone();
        match backend.read() {
            Ok(mut position) => {
                // A paused decoder can still be fetching a range. Keep the
                // scrubber on the requested time until the new frame arrives.
                if let Some(target) = self.paused_seek {
                    if !self.playing && !position.reached(target) {
                        position.seconds = target;
                        position.buffering = true;
                        position.ended = false;
                    } else {
                        self.paused_seek = None;
                        self.settle_until = now + Duration::from_millis(600);
                    }
                }
                self.position = position;
                if self.position.ended {
                    self.playing = false;
                }
                if self.position.buffering {
                    if now.duration_since(*self.waiting_since.get_or_insert(now))
                        > Duration::from_secs(20)
                    {
                        self.error = Some(
                            "Playback timed out. Check the connection or try another codec.".into(),
                        );
                    }
                } else {
                    self.waiting_since = None;
                }
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        if self.error.is_some() {
            self.backend = None;
            self.playing = false;
        }
        cx.notify();
        #[cfg(not(target_os = "macos"))]
        if let Some(old) = old_frame {
            let current = self
                .backend
                .as_ref()
                .and_then(|backend| backend.image.as_ref());
            if current.is_none_or(|img| !Arc::ptr_eq(img, &old)) {
                cx.defer(move |cx| cx.drop_image(old, None));
            }
        }
        self.ticking = self.backend.is_some()
            && (self.playing || self.position.buffering || now < self.settle_until);
        self.ticking.then_some(self.position.buffering)
    }

    fn seek(&mut self, seconds: f64, cx: &mut Context<Self>) {
        if self.position.duration <= 0. {
            return;
        }
        if self.backend.is_some() {
            self.position.seconds = seconds.clamp(0., self.position.duration);
            self.position.ended = false;
            self.seek_after = Some(Instant::now() + Duration::from_millis(100));
            self.schedule(cx);
            cx.notify();
        }
    }

    pub(in crate::workspace) fn key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(backend) = &mut self.backend else {
            return false;
        };
        match key {
            "space" | "enter" => {
                self.playing = !self.playing;
                if self.playing && self.position.ended {
                    backend.seek(0.);
                    self.position.ended = false;
                }
                backend.play(self.playing);
                self.schedule(cx);
            }
            "m" => {
                self.muted = !self.muted;
                backend.mute(self.muted);
            }
            "left" => self.seek(self.position.seconds - 10., cx),
            "right" => self.seek(self.position.seconds + 10., cx),
            "home" => self.seek(0., cx),
            _ => return false,
        }
        cx.notify();
        true
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = v_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap_1()
            .text_sm();
        let Some(player) = self.player.as_ref().filter(|player| player.is_active()) else {
            return body.child("Playback ended. Reopen the file to start again.");
        };
        let Some(backend) = &self.backend else {
            let url = player.url().to_owned();
            return body
                .p_3()
                .child(self.error.clone().unwrap_or_default())
                .child(
                    Button::new("browser-player")
                        .label("Play in browser")
                        .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
                );
        };
        let pos = &self.position;
        let fraction = if pos.duration > 0. {
            (pos.seconds / pos.duration).clamp(0., 1.) as f32
        } else {
            0.
        };
        if (self.slider.read(cx).value().start() - fraction).abs() > 0.0001 {
            self.slider
                .update(cx, |s, cx| s.set_value(fraction, window, cx));
        }
        let stage = div()
            .id("playback")
            .flex()
            .flex_1()
            .w_full()
            .min_h_0()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.key("space", cx);
            }));
        let stage = if let Some(frame) = backend.frame() {
            stage.child(frame)
        } else if pos.buffering {
            stage.child("Loading media…")
        } else if self.video {
            stage.child(if self.playing {
                "Waiting for video…"
            } else {
                "Press Space to play"
            })
        } else {
            stage.text_2xl().child(clock(pos.seconds))
        };
        let mut controls = h_flex()
            .id("playback-controls")
            .w_full()
            .px_1()
            .pb_1()
            .gap_1()
            .overflow_x_scroll();
        for (key, label, tooltip) in [
            (
                "space",
                if self.playing {
                    "Pause"
                } else if pos.ended {
                    "Replay"
                } else {
                    "Play"
                },
                "Play or pause • Space",
            ),
            ("left", "−10s", "Back 10 seconds • ←"),
            ("right", "+10s", "Forward 10 seconds • →"),
            (
                "m",
                if self.muted { "Unmute" } else { "Mute" },
                "Mute or unmute • M",
            ),
        ] {
            controls = controls.child(
                Button::new(key)
                    .compact()
                    .ghost()
                    .label(label)
                    .tooltip(tooltip)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.key(key, cx);
                    })),
            );
        }
        body.child(stage)
            .child(
                div()
                    .w_full()
                    .px_2()
                    .child(Slider::new(&self.slider).disabled(pos.duration <= 0.)),
            )
            .child(
                controls
                    .child(div().flex_1())
                    .child(div().text_xs().child(if pos.buffering {
                        "Buffering…".to_owned()
                    } else {
                        format!("{} / {}", clock(pos.seconds), clock(pos.duration))
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_seek_waits_for_the_new_frame() {
        let mut position = Position {
            duration: 10.,
            seconds: 2.,
            ..Default::default()
        };
        assert!(!position.reached(7.));
        position.seconds = 7.;
        position.buffering = true;
        assert!(!position.reached(7.));
        position.buffering = false;
        assert!(position.reached(7.));
        position.ended = true;
        assert!(position.reached(10.));
        assert!(!position.reached(0.));
    }

    #[test]
    fn time_display() {
        assert_eq!(clock(0.), "0:00");
        assert_eq!(clock(62.9), "1:02");
        assert_eq!(clock(3601.), "1:00:01");
    }
}
