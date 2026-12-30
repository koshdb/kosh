//! Optional libmpv client API v2. Use a software surface instead of a child
//! window so docks, popovers and shortcuts still belong to the application.
use super::Position;
use anyhow::{Context, Result, bail, ensure};
use gpui::{IntoElement, RenderImage, Styled as _};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_ulong, c_void},
    ptr,
    sync::Arc,
};

type Handle = *mut c_void;
#[repr(C)]
struct Param {
    kind: c_int,
    data: Handle,
}
#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: Handle,
}

struct Api {
    create: unsafe extern "C" fn() -> Handle,
    init: unsafe extern "C" fn(Handle) -> c_int,
    set: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    get: unsafe extern "C" fn(Handle, *const c_char, c_int, Handle) -> c_int,
    command: unsafe extern "C" fn(Handle, u64, *const *const c_char) -> c_int,
    wait: unsafe extern "C" fn(Handle, f64) -> *const Event,
    destroy: unsafe extern "C" fn(Handle),
    create_renderer: unsafe extern "C" fn(*mut Handle, Handle, *mut Param) -> c_int,
    update: unsafe extern "C" fn(Handle) -> u64,
    render: unsafe extern "C" fn(Handle, *mut Param) -> c_int,
    free: unsafe extern "C" fn(Handle),
    _library: Library,
}

#[cfg(target_os = "windows")]
fn library() -> Option<Library> {
    use libloading::os::windows::{
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library as Dll,
    };
    let dir = std::env::current_exe().ok()?.parent()?.to_owned();
    // Keep the process working directory and PATH out of DLL resolution.
    for name in ["libmpv-2.dll", "mpv-2.dll"] {
        let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
        if let Ok(lib) = unsafe { Dll::load_with_flags(dir.join(name), flags) } {
            return Some(lib.into());
        }
    }
    None
}

#[cfg(not(target_os = "windows"))]
fn library() -> Option<Library> {
    use std::path::PathBuf;
    // Absolute paths only. Also support a relocatable bin/../lib application
    // bundle, without searching the working directory or environment.
    let bundled = std::env::current_exe().ok().and_then(|exe| {
        let dir = exe.parent()?;
        if !dir.ends_with("bin") {
            return None;
        }
        Some(dir.parent()?.join("lib"))
    });
    [
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/usr/lib64",
        "/usr/lib",
        "/app/lib",
        "/usr/local/lib",
    ]
    .into_iter()
    .map(PathBuf::from)
    .chain(bundled)
    .find_map(|dir| unsafe { Library::new(dir.join("libmpv.so.2")).ok() })
}

impl Api {
    fn load() -> Result<Self> {
        let lib = library().context("Install libmpv 2 for in-app playback.")?;
        // Client ABI v2, with all symbols owned by _library. Keep it loaded
        // through renderer shutdown and termination of the playback threads.
        unsafe {
            let version =
                lib.get::<unsafe extern "C" fn() -> c_ulong>(b"mpv_client_api_version")?;
            ensure!(version() >> 16 == 2, "In-app playback requires libmpv 2.");
            Ok(Self {
                create: *lib.get(b"mpv_create")?,
                init: *lib.get(b"mpv_initialize")?,
                set: *lib.get(b"mpv_set_option_string")?,
                get: *lib.get(b"mpv_get_property")?,
                command: *lib.get(b"mpv_command_async")?,
                wait: *lib.get(b"mpv_wait_event")?,
                destroy: *lib.get(b"mpv_terminate_destroy")?,
                create_renderer: *lib.get(b"mpv_render_context_create")?,
                update: *lib.get(b"mpv_render_context_update")?,
                render: *lib.get(b"mpv_render_context_render")?,
                free: *lib.get(b"mpv_render_context_free")?,
                _library: lib,
            })
        }
    }
}

// Force a media container, never probe for playlist, script or archive formats.
fn demuxer(mime: &str) -> Result<&'static CStr> {
    Ok(match mime {
        "audio/mp4" | "video/mp4" | "video/quicktime" | "video/3gpp" => c"mov",
        "video/webm" | "audio/webm" | "video/x-matroska" => c"matroska",
        "audio/ogg" | "video/ogg" => c"ogg",
        "video/mpeg" => c"mpeg",
        "audio/mpeg" => c"mp3",
        "audio/aac" => c"aac",
        "audio/wav" => c"wav",
        "audio/flac" => c"flac",
        "audio/aiff" => c"aiff",
        _ => bail!("Unsupported media type"),
    })
}

pub(super) struct Backend {
    api: Api,
    handle: Handle,
    renderer: Handle,
    loaded: bool,
    waiting_for_seek: bool,
    pub(super) image: Option<Arc<RenderImage>>,
}

impl Backend {
    pub(super) fn new(content: &str, mime: &str) -> Result<Self> {
        let format = demuxer(mime)?;
        let url = CString::new(content)?;
        let api = Api::load()?;
        let handle = unsafe { (api.create)() };
        ensure!(!handle.is_null(), "Cannot initialize the media player");
        let mut backend = Self {
            api,
            handle,
            renderer: ptr::null_mut(),
            loaded: false,
            waiting_for_seek: false,
            image: None,
        };
        let video = mime.starts_with("video/");
        // The only input is our own loopback URL. Restrict the outer transport
        // to HTTP/TCP and forbid nested protocols, attachments and references.
        for (key, value) in [
            (c"config", c"no"),
            (c"terminal", c"no"),
            (c"load-scripts", c"no"),
            (c"ytdl", c"no"),
            (c"autoload-files", c"no"),
            (c"sub-auto", c"no"),
            (c"audio-file-auto", c"no"),
            (c"cover-art-auto", c"no"),
            (c"embeddedfonts", c"no"),
            (c"ordered-chapters", c"no"),
            (c"load-unsafe-playlists", c"no"),
            (c"access-references", c"no"),
            (c"stream-lavf-o", c"protocol_whitelist=[http,tcp]"),
            (c"demuxer", c"lavf"),
            (c"demuxer-lavf-format", format),
            (c"demuxer-lavf-o", c"protocol_whitelist=none"),
            (c"network-timeout", c"4"),
            (c"cache-on-disk", c"no"),
            (c"cache-secs", c"3"),
            (c"demuxer-max-bytes", c"4MiB"),
            (c"demuxer-max-back-bytes", c"1MiB"),
            (c"vd-lavc-threads", c"2"),
            (c"audio-display", c"no"),
            // Headless test runners have no sound device. Decode and clock
            // the real audio stream without sending sound to a speaker.
            #[cfg(test)]
            (c"ao", c"null"),
            (c"sid", c"no"),
            (c"vo", c"libmpv"),
            (c"vid", if video { c"auto" } else { c"no" }),
            (c"osd-level", c"0"),
            (c"pause", c"yes"),
            (c"keep-open", c"yes"),
            (c"idle", c"yes"),
        ] {
            ensure!(
                unsafe { (backend.api.set)(handle, key.as_ptr(), value.as_ptr()) } >= 0,
                "The installed libmpv does not support the required playback options."
            );
        }
        ensure!(
            unsafe { (backend.api.init)(handle) } >= 0,
            "Cannot start the media player"
        );
        if video {
            let mut params = [
                Param {
                    kind: 1,
                    data: c"sw".as_ptr().cast_mut().cast(),
                },
                Param {
                    kind: 0,
                    data: ptr::null_mut(),
                },
            ];
            ensure!(
                unsafe {
                    (backend.api.create_renderer)(
                        &mut backend.renderer,
                        handle,
                        params.as_mut_ptr(),
                    )
                } >= 0,
                "Cannot create the video surface"
            );
        }
        ensure!(
            backend.command(c"loadfile", &url, c"replace"),
            "Cannot load the selected file"
        );
        Ok(backend)
    }

    fn command(&self, name: &CStr, a: &CStr, b: &CStr) -> bool {
        let args = [name.as_ptr(), a.as_ptr(), b.as_ptr(), ptr::null()];
        unsafe { (self.api.command)(self.handle, 0, args.as_ptr()) >= 0 }
    }

    pub(super) fn play(&self, on: bool) {
        self.command(c"set", c"pause", if on { c"no" } else { c"yes" });
    }
    pub(super) fn mute(&self, on: bool) {
        self.command(c"set", c"mute", if on { c"yes" } else { c"no" });
    }
    pub(super) fn seek(&mut self, seconds: f64) {
        if let Ok(value) = CString::new(seconds.to_string()) {
            self.waiting_for_seek = self.command(c"seek", &value, c"absolute+exact");
        }
    }

    fn number(&self, key: &CStr) -> f64 {
        let mut value = 0f64;
        // MPV_FORMAT_DOUBLE writes one C double on success.
        if unsafe {
            (self.api.get)(
                self.handle,
                key.as_ptr(),
                5,
                ptr::from_mut(&mut value).cast(),
            )
        } >= 0
            && value.is_finite()
        {
            value.max(0.)
        } else {
            0.
        }
    }

    fn flag(&self, key: &CStr) -> bool {
        let mut value: c_int = 0;
        // MPV_FORMAT_FLAG writes one int.
        unsafe {
            (self.api.get)(
                self.handle,
                key.as_ptr(),
                3,
                ptr::from_mut(&mut value).cast(),
            ) >= 0
                && value != 0
        }
    }

    pub(super) fn read(&mut self) -> Result<Position> {
        for _ in 0..64 {
            // An event is borrowed only until the next mpv_wait_event.
            let event = unsafe { &*(self.api.wait)(self.handle, 0.) };
            match event.id {
                0 => break,
                1 | 7 => bail!("Cannot decode this file with the installed codecs."),
                8 => self.loaded = true,
                // MPV_EVENT_PLAYBACK_RESTART is sent even while paused.
                // The chosen frame can be far from the requested timestamp.
                21 => self.waiting_for_seek = false,
                _ => (),
            }
        }
        if !self.renderer.is_null() && unsafe { (self.api.update)(self.renderer) } & 1 != 0 {
            self.draw()?;
        }
        Ok(Position {
            seconds: self.number(c"time-pos"),
            duration: self.number(c"duration"),
            ended: self.flag(c"eof-reached"),
            buffering: self.waiting_for_seek
                || !self.loaded
                || self.flag(c"paused-for-cache")
                || self.flag(c"seeking"),
        })
    }

    pub(super) fn frame(&self) -> Option<gpui::AnyElement> {
        self.image
            .clone()
            .map(|img| gpui::img(img).size_full().into_any_element())
    }
    fn draw(&mut self) -> Result<()> {
        let width = self.number(c"dwidth");
        let height = self.number(c"dheight");
        if width < 1. || height < 1. {
            return Ok(());
        }
        let scale = (960. / width).min(540. / height).min(1.);
        let w = (width * scale).round().clamp(1., 960.) as u32;
        let h = (height * scale).round().clamp(1., 540.) as u32;
        let mut size = [w as c_int, h as c_int];
        let mut stride = w as usize * 4;
        let mut block: c_int = 0;
        let mut pixels = vec![0u8; stride * h as usize];
        ensure!(
            pixels.as_ptr().cast::<u32>().is_aligned(),
            "Unaligned video buffer"
        );
        // SW_SIZE, SW_FORMAT, SW_STRIDE and SW_POINTER refer to writable
        // storage for this synchronous render call only. Never wait for vsync.
        let mut params = [
            Param {
                kind: 12,
                data: ptr::from_mut(&mut block).cast(),
            },
            Param {
                kind: 17,
                data: size.as_mut_ptr().cast(),
            },
            Param {
                kind: 18,
                data: c"bgr0".as_ptr().cast_mut().cast(),
            },
            Param {
                kind: 19,
                data: ptr::from_mut(&mut stride).cast(),
            },
            Param {
                kind: 20,
                data: pixels.as_mut_ptr().cast(),
            },
            Param {
                kind: 0,
                data: ptr::null_mut(),
            },
        ];
        ensure!(
            unsafe { (self.api.render)(self.renderer, params.as_mut_ptr()) } >= 0,
            "Cannot display this video"
        );
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        let frame = image::RgbaImage::from_raw(w, h, pixels).context("Invalid video frame")?;
        self.image = Some(Arc::new(RenderImage::new([image::Frame::new(frame)])));
        Ok(())
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        unsafe {
            if !self.renderer.is_null() {
                (self.api.free)(self.renderer);
            }
            (self.api.destroy)(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{Read, listen};
    use super::*;
    use std::time::Duration;
    use tokio::{sync::mpsc, time::timeout};

    // Three seconds of mono 16-bit PCM, with no external audio assets.
    fn silence() -> Vec<u8> {
        let mut wav = b"RIFF".to_vec();
        wav.extend(96036_u32.to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend([1, 0, 1, 0]);
        wav.extend(16000_u32.to_le_bytes());
        wav.extend(32000_u32.to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(96000_u32.to_le_bytes());
        wav.resize(96044, 0);
        wav
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires a compatible libmpv 2 runtime"]
    async fn native_preview_playback() -> Result<()> {
        // The MOV contains 90 synthetic 160x90 grayscale frames at 30 fps.
        let movie = include_bytes!("../../../tests/fixtures/grayscale.mov");
        for (kind, data) in [
            ("audio/wav", silence()),
            ("video/quicktime", movie.to_vec()),
        ] {
            let (tx, mut rx) = mpsc::channel::<Read>(1);
            let player = listen(kind, data.len() as u64, tx).await?;
            let reader = tokio::spawn(async move {
                while let Some(read) = rx.recv().await {
                    let start = read.offset as usize;
                    let _ = read.reply.send(data[start..start + read.length].to_vec());
                }
            });
            let mut backend = Backend::new(&format!("{}/content", player.url()), kind)?;
            backend.mute(true);
            let wait = |backend: &mut Backend, check: fn(&Position) -> bool| -> Result<()> {
                let deadline = std::time::Instant::now() + Duration::from_secs(12);
                loop {
                    let state = backend.read()?;
                    if check(&state) {
                        return Ok(());
                    }
                    ensure!(
                        std::time::Instant::now() < deadline,
                        "Timed out playing {kind} at {} of {} seconds",
                        state.seconds,
                        state.duration
                    );
                    std::thread::sleep(Duration::from_millis(30));
                }
            };
            wait(&mut backend, |p| {
                !p.buffering && (p.duration - 3.).abs() < 0.1
            })?;
            // Seek before the audio sink has buffered any samples. While
            // pausing a running stream, time-pos includes device latency.
            ensure!(backend.flag(c"pause"), "Playback started without a request");
            backend.seek(1.5);
            wait(&mut backend, |p| {
                !p.buffering && (p.seconds - 1.5).abs() < 0.1
            })?;
            backend.play(true);
            wait(&mut backend, |p| p.seconds > 1.75)?;
            backend.play(false);
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            while !backend.flag(c"pause") {
                ensure!(std::time::Instant::now() < deadline, "Pause timed out");
                std::thread::sleep(Duration::from_millis(20));
            }
            let paused = backend.read()?.seconds;
            std::thread::sleep(Duration::from_millis(180));
            ensure!(
                (backend.read()?.seconds - paused).abs() < 0.1,
                "Playback did not pause"
            );
            backend.play(true);
            wait(&mut backend, |p| p.ended)?;
            if kind.starts_with("video/") {
                ensure!(backend.image.is_some(), "Missing decoded video frame");
            }
            backend.seek(0.);
            backend.play(true);
            wait(&mut backend, |p| {
                !p.ended && p.seconds > 0.05 && p.seconds < 1.5
            })?;
            drop(backend);
            drop(player);
            timeout(Duration::from_secs(3), reader).await??;
            println!("{kind} decoded, sought, replayed and closed");
        }
        Ok(())
    }

    #[test]
    fn only_known_containers_are_enabled() {
        assert_eq!(demuxer("audio/wav").unwrap(), c"wav");
        assert_eq!(demuxer("video/mp4").unwrap(), c"mov");
        assert!(demuxer("application/x-mpegURL").is_err());
    }
}
