//! Read-only folder browsing. Only explicit navigation or opening a file reads S3.
use super::*;
mod document;
mod viewer;
use anyhow::{Context as _, Result, ensure};
use database_domain::{QueryResult, Value};
use database_drivers::DatabaseSession;
use gpui::{KeyDownEvent, RenderImage, ScrollStrategy};
use serde_json::json;
use std::io::Cursor;
use ui_components::{Disableable as _, input::Input};

const CHUNK: usize = 256 * 1024;
const MAX_PREVIEW: u64 = 12 * 1024 * 1024;
const PAGE_SIZE: usize = 200;

#[derive(Clone)]
struct Entry {
    folder: bool,
    key: String,
    size: Option<u64>,
    modified: String,
    etag: Option<String>,
}

#[derive(Default)]
struct Listing {
    entries: Vec<Entry>,
    next: Option<String>,
}

fn parse_listing(result: QueryResult, prefix: &str) -> Result<Listing> {
    let grid = result.grid;
    ensure!(
        grid.col_count == 5 && grid.row_count <= PAGE_SIZE,
        "Unexpected folder listing"
    );
    let mut entries = Vec::with_capacity(grid.row_count);
    for n in 0..grid.row_count {
        let text = |col| match grid.get(n, col) {
            Some(Value::Text(s)) => Some(s.as_str()),
            _ => None,
        };
        let folder = match text(0) {
            Some("folder") => true,
            Some("file") => false,
            _ => anyhow::bail!("Unknown S3 item"),
        };
        let key = text(1).context("Missing S3 key")?;
        let name = key
            .strip_prefix(prefix)
            .context("Key outside this folder")?;
        ensure!(
            !key.is_empty()
                && folder == name.ends_with('/')
                && (!name.is_empty() || !key.ends_with('/')),
            "Invalid S3 item"
        );
        ensure!(
            !name.strip_suffix('/').unwrap_or(name).contains('/'),
            "Unexpected nested key"
        );
        entries.push(Entry {
            folder,
            key: key.to_owned(),
            size: match grid.get(n, 2) {
                Some(Value::I64(v)) => u64::try_from(*v).ok(),
                _ => None,
            },
            modified: text(3)
                .unwrap_or_default()
                .replace('T', " ")
                .chars()
                .take(16)
                .collect(),
            etag: text(4).map(str::to_owned),
        });
    }
    let next = if result.has_more {
        Some(
            result
                .messages
                .into_iter()
                .next()
                .filter(|s| !s.is_empty())
                .context("Missing continuation token")?,
        )
    } else {
        None
    };
    Ok(Listing { entries, next })
}

pub(super) async fn read_chunk(
    session: &dyn DatabaseSession,
    key: &str,
    etag: Option<&str>,
    offset: u64,
    length: usize,
) -> Result<Vec<u8>> {
    ensure!(
        session.engine() == &EngineKind::S3 && (1..=CHUNK).contains(&length),
        "Invalid S3 range"
    );
    let query = format!(
        "READ {}",
        json!({"key":key,"offset":offset,"length":length,"etag":etag})
    );
    let result = session.execute(&query, 1).await?;
    match result.grid.get(0, 0) {
        Some(Value::Bytes(bytes)) if bytes.len() <= length => Ok(bytes.to_vec()),
        _ => anyhow::bail!("Invalid S3 file response. Check the installed driver."),
    }
}

struct Raster {
    image: Arc<RenderImage>,
    width: u32,
    height: u32,
    document: Option<document::Document>,
}

enum Opened {
    Text(String, bool),
    Image(Raster),
    Player(media::Player),
}

enum Preview {
    Text(Entity<InputState>, bool),
    Image(Raster),
    Player(Entity<media::Viewer>),
}

fn image_key(key: &str) -> bool {
    key.rsplit_once('.').is_some_and(|(_, suffix)| {
        matches!(
            suffix.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "tif" | "tiff"
        )
    })
}

fn decode_image(bytes: Vec<u8>) -> Result<Opened> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    ensure!(
        matches!(
            reader.format(),
            Some(
                image::ImageFormat::Jpeg
                    | image::ImageFormat::Png
                    | image::ImageFormat::Gif
                    | image::ImageFormat::WebP
                    | image::ImageFormat::Bmp
                    | image::ImageFormat::Ico
                    | image::ImageFormat::Tiff
            )
        ),
        "Unsupported image format"
    );
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader.into_decoder()?;
    let (width, height) = image::ImageDecoder::dimensions(&decoder);
    ensure!(
        u64::from(width) * u64::from(height) <= 12_000_000,
        "Preview supports images up to 12 megapixels"
    );
    let img = image::DynamicImage::from_decoder(decoder)?;
    let pixels = if width.max(height) > 2048 {
        img.thumbnail(2048, 2048)
    } else {
        img
    }
    .into_rgba8();
    Ok(Opened::Image(Raster {
        image: render_image(pixels),
        width,
        height,
        document: None,
    }))
}

fn render_image(mut pixels: image::RgbaImage) -> Arc<RenderImage> {
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
}

fn decode_text(bytes: &[u8], truncated: bool) -> Result<String> {
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) if truncated && e.error_len().is_none() => {
            std::str::from_utf8(&bytes[..e.valid_up_to()])?
        }
        _ => anyhow::bail!("No preview for this binary format"),
    };
    ensure!(!text.contains('\0'), "No preview for this binary format");
    Ok(text.trim_start_matches('\u{feff}').to_string())
}

async fn open(
    session: Arc<dyn DatabaseSession>,
    entry: Entry,
    request: std::sync::Weak<()>,
) -> Result<Opened> {
    ensure!(request.strong_count() > 0, "Preview closed");
    let size = entry.size.context("No size available for this object")?;
    let image = image_key(&entry.key);
    if media::mime(&entry.key).is_some() {
        return media::start(session, entry.key, entry.etag, size)
            .await
            .map(Opened::Player);
    }
    let mut pdf = entry
        .key
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("pdf"));
    ensure!(
        !(image || pdf) || size <= MAX_PREVIEW,
        "Images and PDFs can be previewed up to 12 MiB"
    );
    let mut limit = if image || pdf {
        size
    } else {
        size.min(CHUNK as u64)
    };
    let mut data = Vec::with_capacity(limit as usize);
    while (data.len() as u64) < limit {
        // Finish any in-flight request so the worker's response stays in sync.
        // Once the view closes we must not schedule the next range.
        ensure!(request.strong_count() > 0, "Preview closed");
        ensure!(
            limit <= CHUNK as u64 || entry.etag.is_some(),
            "This endpoint did not supply an ETag for a multi-part preview"
        );
        let len = (limit as usize - data.len()).min(CHUNK);
        let chunk = read_chunk(
            &*session,
            &entry.key,
            entry.etag.as_deref(),
            data.len() as u64,
            len,
        )
        .await?;
        ensure!(
            chunk.len() == len,
            "Object size changed. Refresh the folder."
        );
        if data.is_empty() && chunk.starts_with(b"%PDF-") {
            ensure!(size <= MAX_PREVIEW, "PDF exceeds the 12 MiB preview limit");
            pdf = true;
            limit = size;
        }
        data.extend_from_slice(&chunk);
    }
    ensure!(request.strong_count() > 0, "Preview closed");
    if pdf {
        tokio::task::spawn_blocking(move || document::render(Arc::new(data), 0))
            .await?
            .map(Opened::Image)
    } else if image {
        tokio::task::spawn_blocking(move || decode_image(data)).await?
    } else {
        Ok(Opened::Text(
            decode_text(&data, size > limit)?,
            size > limit,
        ))
    }
}

// A folder prefix is a literal S3 key segment. Do not normalize it as a path.
fn parent(folder: &str) -> &str {
    let trimmed = folder.strip_suffix('/').unwrap_or(folder);
    trimmed.rfind('/').map_or("", |i| &trimmed[..=i])
}

#[derive(Clone)]
enum Move {
    Folder(String),
    Next,
    Previous,
    Refresh,
}

pub(super) struct Browser {
    pub(super) id: Uuid,
    root: String,
    bucket: String,
    folder: String,
    cursors: Vec<String>,
    truncated_history: bool,
    listing: Listing,
    selected: usize,
    preview: Option<Preview>,
    zoom: Option<u16>,
    pan: ScrollHandle,
    request: Arc<()>,
    busy: bool,
    error: Option<String>,
    scroll: UniformListScrollHandle,
}

impl Browser {
    fn new(profile: &ConnectionProfile) -> Self {
        Self {
            id: profile.id,
            root: profile.options.get("prefix").cloned().unwrap_or_default(),
            bucket: profile.database.clone(),
            folder: String::new(),
            cursors: Vec::new(),
            truncated_history: false,
            listing: Listing::default(),
            selected: 0,
            preview: None,
            zoom: None,
            pan: ScrollHandle::new(),
            request: Arc::new(()),
            busy: false,
            error: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn clear_preview(&mut self, cx: &mut App) {
        match self.preview.take() {
            Some(Preview::Image(raster)) => cx.defer(move |cx| cx.drop_image(raster.image, None)),
            Some(Preview::Player(viewer)) => viewer.update(cx, |v, cx| v.stop(cx)),
            _ => {}
        }
        self.zoom = None;
        self.pan = ScrollHandle::new();
        self.request = Arc::new(());
        self.busy = false;
        self.error = None;
    }
}

impl KoshWorkspace {
    // Each dock body is a separately cached view. A completed background read
    // or a selection change must invalidate it even when focus does not move.
    fn refresh_files(&self, cx: &mut Context<Self>) {
        if let Some(panel) = self
            .dock_panels
            .get(WorkspaceSection::Files.panel_id_name())
        {
            App::notify(cx, panel.view().entity_id());
        }
        cx.notify();
    }

    pub(super) fn is_file_focus(&self, focus: &FocusHandle, cx: &App) -> bool {
        *focus == self.file_focus
            || matches!(self.files.as_ref().and_then(|b|b.preview.as_ref()),Some(Preview::Text(doc,_)) if doc.focus_handle(cx)==*focus)
    }

    pub(super) fn sync_media_visibility(&mut self, cx: &mut Context<Self>) {
        if self
            .files
            .as_ref()
            .is_some_and(|b| matches!(b.preview, Some(Preview::Player(_))))
            && !self.visible_section(WorkspaceSection::Files, cx)
        {
            if let Some(b) = &mut self.files {
                b.clear_preview(cx);
            }
            self.refresh_files(cx);
        }
    }

    pub(super) fn clear_files(&mut self, cx: &mut App) {
        if let Some(mut files) = self.files.take() {
            files.clear_preview(cx);
            if let Some(panel) = self
                .dock_panels
                .get(WorkspaceSection::Files.panel_id_name())
            {
                cx.notify(panel.view().entity_id());
            }
        }
    }

    pub(super) fn find_file_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Preview::Text(doc, _)) = self.files.as_ref().and_then(|b| b.preview.as_ref()) {
            doc.update(cx, |state, cx| state.open_search(window, cx));
        }
    }

    pub(super) fn open_files(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self
            .profiles
            .iter()
            .find(|p| p.id == id && p.engine == EngineKind::S3)
        else {
            return;
        };
        if !self.manager.is_connected(id) {
            self.connect_profile(id, false, window, cx);
            return;
        }
        let fresh = self.files.as_ref().is_none_or(|f| f.id != id);
        if fresh {
            let browser = Browser::new(profile);
            if let Some(old) = &mut self.files {
                old.clear_preview(cx);
            }
            self.files = Some(browser);
        }
        self.reveal_section(WorkspaceSection::Files, window, cx);
        if fresh {
            self.navigate_files(Move::Refresh, window, cx);
        }
        self.refresh_files(cx);
    }

    pub(super) fn visible_bucket(&self, p: &ConnectionProfile) -> bool {
        p.engine == EngineKind::S3
            && (!p.hidden || self.show_hidden_connections)
            && (self.prefs.active_project.is_none() || p.folder == self.prefs.active_project)
    }

    pub(super) fn show_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self
            .active_connection_id
            .filter(|id| {
                self.profiles
                    .iter()
                    .any(|p| p.id == *id && self.visible_bucket(p))
            })
            .or_else(|| {
                self.files.as_ref().map(|f| f.id).filter(|id| {
                    self.profiles
                        .iter()
                        .any(|p| p.id == *id && self.visible_bucket(p))
                })
            });
        if let Some(id) = id {
            self.open_files(id, window, cx);
        } else {
            self.clear_files(cx);
            self.reveal_section(WorkspaceSection::Files, window, cx);
        }
    }

    fn navigate_files(&mut self, movement: Move, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.files.as_mut() else {
            return;
        };
        if b.busy {
            return;
        }
        let Some(session) = self.manager.get_session(b.id) else {
            b.error = Some("Session closed. Reconnect to browse this bucket.".into());
            self.refresh_files(cx);
            return;
        };
        let mut folder = b.folder.clone();
        let mut cursors = b.cursors.clone();
        let mut truncated = b.truncated_history;
        match movement {
            Move::Folder(name) => {
                folder = name;
                cursors.clear();
                truncated = false;
            }
            Move::Next => {
                let Some(next) = b.listing.next.clone() else {
                    return;
                };
                if cursors.contains(&next) {
                    b.error = Some("Repeated page token. Refresh the folder.".into());
                    self.refresh_files(cx);
                    return;
                }
                cursors.push(next);
                if cursors.len() > 64 {
                    cursors.remove(0);
                    truncated = true;
                }
            }
            Move::Previous => {
                if (truncated && cursors.len() == 1) || cursors.pop().is_none() {
                    return;
                }
            }
            Move::Refresh => {
                cursors.clear();
                truncated = false;
            }
        }
        b.clear_preview(cx);
        let req = Arc::downgrade(&b.request);
        b.busy = true;
        self.file_focus.focus(window);
        let prefix = format!("{}{}", b.root, folder);
        let query = format!(
            "BROWSE {}",
            json!({"prefix":folder,"cursor":cursors.last()})
        );
        let manager = self.manager.clone();
        self.spawn_workspace_task(window, cx, async move |this, cx| {
            let result = run_on_tokio(manager.runtime(), async move {
                let page = session.execute(&query, PAGE_SIZE).await.map_err(|error| {
                    if error.to_string().contains("Use LIST [prefix] or GET") {
                        anyhow::anyhow!("This S3 driver only supports the objects table. Install a matching driver to browse folders.")
                    } else {
                        error
                    }
                })?;
                parse_listing(page, &prefix)
            })
            .await;
            let _ = this.update_in(cx, |this, _, cx| {
                let Some(b) = this
                    .files
                    .as_mut()
                    .filter(|b| req.ptr_eq(&Arc::downgrade(&b.request)))
                else {
                    return;
                };
                b.busy = false;
                match result {
                    Ok(listing) => {
                        b.folder = folder;
                        b.cursors = cursors;
                        b.truncated_history = truncated;
                        b.listing = listing;
                        b.selected = 0;
                        b.scroll = UniformListScrollHandle::new();
                    }
                    Err(err) => b.error = Some(err.to_string()),
                }
                this.refresh_files(cx);
            });
        })
        .detach();
        self.refresh_files(cx);
    }

    fn open_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = &mut self.files else {
            return;
        };
        if b.busy {
            return;
        }
        let Some(entry) = b.listing.entries.get(b.selected).cloned() else {
            return;
        };
        if entry.folder {
            if let Some(folder) = entry.key.strip_prefix(&b.root) {
                let folder = folder.to_owned();
                self.navigate_files(Move::Folder(folder), window, cx);
            }
            return;
        }
        let Some(session) = self.manager.get_session(b.id) else {
            b.error = Some("Session closed. Reconnect to browse this bucket.".into());
            self.refresh_files(cx);
            return;
        };
        b.clear_preview(cx);
        b.busy = true;
        let req = Arc::downgrade(&b.request);
        let manager = self.manager.clone();
        self.file_focus.focus(window);
        self.spawn_workspace_task(window, cx, async move |this, cx| {
            let result = run_on_tokio(manager.runtime(), open(session, entry, req.clone())).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let floating = this.panel_windows.iter().find(|p| p.section == WorkspaceSection::Files).map(|p| p.handle);
                let focused = if let Some(handle) = floating {
                    handle.update(cx, |_, popup, _| this.file_focus.is_focused(popup)).unwrap_or(false)
                } else {
                    this.file_focus.is_focused(window) && this.visible_section(WorkspaceSection::Files, cx)
                };
                let Some(b) = this.files.as_mut().filter(|b| req.ptr_eq(&Arc::downgrade(&b.request))) else {
                    return;
                };
                b.busy = false;
                if !focused {
                    this.refresh_files(cx);
                    return;
                }
                match result {
                    Ok(Opened::Text(text, truncated)) => {
                        let doc = cx.new(|cx| {
                            InputState::new(window, cx)
                                .multi_line(true)
                                .searchable(true)
                                .default_value(text)
                        });
                        let focus = doc.focus_handle(cx);
                        if let Some(handle) = floating {
                            let _ = handle.update(cx, |_, popup, _| focus.focus(popup));
                        } else {
                            focus.focus(window);
                        }
                        b.preview = Some(Preview::Text(doc, truncated));
                    }
                    Ok(Opened::Image(raster)) => b.preview = Some(Preview::Image(raster)),
                    Ok(Opened::Player(player)) => {
                        b.preview =
                            Some(Preview::Player(cx.new(|cx| media::Viewer::new(player, cx))));
                    }
                    Err(err) => b.error = Some(err.to_string()),
                }
                this.refresh_files(cx);
            });
        })
        .detach();
        self.refresh_files(cx);
    }
}

fn display_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let exp = ((bytes.ilog2() / 10) as usize).min(4);
    format!(
        "{:.1} {}",
        bytes as f64 / (1u64 << (10 * exp)) as f64,
        ["B", "KiB", "MiB", "GiB", "TiB"][exp]
    )
}

impl KoshWorkspace {
    fn close_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(b) = self.files.as_mut() {
            b.clear_preview(cx);
        }
        self.file_focus.focus(window);
        self.refresh_files(cx);
    }

    pub(super) fn files_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = ev.keystroke.key.as_str();
        let mods = ev.keystroke.modifiers;
        let Some(b) = &mut self.files else {
            if !self.file_focus.is_focused(window)
                || mods != gpui::Modifiers::default()
                || key != "enter"
            {
                return false;
            }
            let mut buckets = self
                .profiles
                .iter()
                .filter(|p| self.visible_bucket(p))
                .map(|p| p.id);
            match (buckets.next(), buckets.next()) {
                (None, _) => self.open_connection_modal_focused(window, cx),
                (Some(id), None) => self.open_files(id, window, cx),
                _ => self.open_search_with_mode(SearchMode::QuickOpen, window, cx),
            }
            return true;
        };
        let text = matches!(&b.preview,Some(Preview::Text(doc,_)) if doc.focus_handle(cx).contains_focused(window,cx));
        if !text && !self.file_focus.is_focused(window) {
            return false;
        }
        if key == "escape" && (b.preview.is_some() || b.busy || b.error.is_some()) {
            self.close_preview(window, cx);
            return true;
        }
        if b.preview.is_some() && !text && !mods.platform && !mods.control && !mods.alt {
            return self.viewer_key(key, window, cx);
        }
        if b.preview.is_some() || text {
            return false;
        }
        if crate::theme_and_preferences_bridge::primary_mod_held(mods) && key == "c" {
            if let Some(entry) = b.listing.entries.get(b.selected) {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(entry.key.clone()));
                self.status_notice = "Copied object key".into();
                self.refresh_files(cx);
            }
            return true;
        }
        if mods.platform || mods.control || mods.alt || mods.shift || b.busy {
            return false;
        }
        match key {
            "up" | "down" | "home" | "end" => {
                let last = b.listing.entries.len().saturating_sub(1);
                b.selected = match key {
                    "home" => 0,
                    "end" => last,
                    "up" => b.selected.saturating_sub(1),
                    _ => (b.selected + 1).min(last),
                };
                b.scroll.scroll_to_item(b.selected, ScrollStrategy::Center);
                self.refresh_files(cx);
            }
            "enter" | "right" | "space" => self.open_file(window, cx),
            "backspace" | "left" if !b.folder.is_empty() => {
                let folder = parent(&b.folder).to_string();
                self.navigate_files(Move::Folder(folder), window, cx);
            }
            "pageup" => self.navigate_files(Move::Previous, window, cx),
            "pagedown" => self.navigate_files(Move::Next, window, cx),
            "f5" => self.navigate_files(Move::Refresh, window, cx),
            _ => return false,
        }
        true
    }

    pub(super) fn files_panel(&self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = &self.theme;
        let pane = v_flex()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .bg(theme.bg_surface)
            .track_focus(&self.file_focus)
            .text_sm();
        let Some(b) = &self.files else {
            let mut profiles = v_flex().gap_1().p_4().child("Open an S3 bucket").child(
                div()
                    .text_xs()
                    .text_color(theme.text_secondary)
                    .child(format!(
                        "Choose a bucket or use {} and search for Browse.",
                        self.keymap.display_for("quick_open")
                    )),
            );
            for (i, p) in self
                .profiles
                .iter()
                .filter(|p| self.visible_bucket(p))
                .enumerate()
            {
                let id = p.id;
                profiles = profiles.child(
                    Button::new(("s3-profile", i))
                        .ghost()
                        .icon(IconName::Folder)
                        .label(p.name.clone())
                        .on_click(cx.listener(move |this, _, w, cx| this.open_files(id, w, cx))),
                );
            }
            return pane
                .id("s3-profiles")
                .overflow_y_scroll()
                .child(profiles)
                .child(
                    Button::new("new-object-profile")
                        .label("New connection")
                        .on_click(
                            cx.listener(|this, _, w, cx| this.open_connection_modal_focused(w, cx)),
                        ),
                )
                .into_any_element();
        };
        let mut header = h_flex()
            .w_full()
            .flex_none()
            .pl(cx.theme().panel_grip_inset().max(px(6.)))
            .pr_1()
            .py_1()
            .gap_1()
            .bg(theme.bg_header)
            .border_b_1()
            .border_color(theme.border);
        if let Some(preview) = &b.preview {
            let title = b.listing.entries[b.selected].key.clone();
            header = header
                .child(
                    Button::new("back-to-folder")
                        .compact()
                        .ghost()
                        .icon(IconName::ArrowLeft)
                        .tooltip("Back to folder • Esc")
                        .on_click(cx.listener(|this, _, w, cx| this.close_preview(w, cx))),
                )
                .child(div().flex_1().min_w_0().truncate().child(title));
            return match preview {
                Preview::Text(doc, cut) => pane
                    .child(header.child(if *cut { "First 256 KiB" } else { "Read only" }))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(Input::new(doc).disabled(true).h_full()),
                    ),
                Preview::Image(raster) => pane.child(header).child(self.raster_view(b, raster, cx)),
                Preview::Player(player) => pane.child(header).child(player.clone()),
            }
            .into_any_element();
        }
        let up = parent(&b.folder).to_owned();
        header =
            header
                .child(
                    Button::new("s3-parent")
                        .compact()
                        .ghost()
                        .icon(IconName::ArrowUp)
                        .tooltip("Parent folder • Backspace")
                        .disabled(b.folder.is_empty() || b.busy)
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.navigate_files(Move::Folder(up.clone()), w, cx)
                        })),
                )
                .child(
                    h_flex()
                        .id("s3-breadcrumb")
                        .flex_1()
                        .min_w_0()
                        .overflow_x_scroll()
                        .child(
                            Button::new("s3-root")
                                .compact()
                                .ghost()
                                .icon(IconName::FolderOpen)
                                .label(format!("{} / {}", b.bucket, b.root))
                                .disabled(b.busy)
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.navigate_files(Move::Folder(String::new()), w, cx)
                                })),
                        )
                        .children(b.folder.match_indices('/').enumerate().map(
                            |(index, (i, _))| {
                                let path = b.folder[..=i].to_owned();
                                let name = b.folder[..i]
                                    .rsplit('/')
                                    .next()
                                    .unwrap_or_default()
                                    .to_string();
                                Button::new(("s3-crumb", index))
                                    .compact()
                                    .ghost()
                                    .label(format!("{name} /"))
                                    .disabled(b.busy)
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.navigate_files(Move::Folder(path.clone()), w, cx)
                                    }))
                            },
                        )),
                )
                .child(
                    Button::new("s3-refresh")
                        .compact()
                        .ghost()
                        .icon(IconName::Redo)
                        .tooltip("Refresh folder • F5")
                        .disabled(b.busy)
                        .on_click(
                            cx.listener(|this, _, w, cx| this.navigate_files(Move::Refresh, w, cx)),
                        ),
                )
                .child(
                    Button::new("s3-grid")
                        .compact()
                        .ghost()
                        .icon(IconName::Table2)
                        .tooltip("Flat object grid")
                        .on_click(cx.listener(|this, _, w, cx| {
                            if let Some(id) = this.files.as_ref().map(|b| b.id)
                                && let Some(table) = this
                                    .catalogs
                                    .get(&id)
                                    .and_then(|c| c.databases.first())
                                    .and_then(|db| db.schemas.first())
                                    .and_then(|s| s.tables.first())
                                    .cloned()
                            {
                                this.open_table_data(id, &table, w, cx);
                            }
                        })),
                );
        let mut pane = pane.child(header);
        if let Some(error) = &b.error {
            pane = pane.child(
                div()
                    .px_3()
                    .py_1()
                    .text_sm()
                    .bg(theme.bg_elevated)
                    .child(error.clone()),
            );
        }
        let count = b.listing.entries.len();
        let wide = window.viewport_size().width > px(840.);
        let mut footer = h_flex()
            .border_t_1()
            .border_color(theme.border)
            .items_center()
            .min_w_0()
            .px_2()
            .py_1()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.text_secondary)
                    .child(if b.busy {
                        "Loading…".into()
                    } else {
                        format!("{count} items · Read only")
                    }),
            );
        if let Some(entry) = b.listing.entries.get(b.selected) {
            let media = media::mime(&entry.key).is_some() && !entry.folder;
            let key = entry.key.clone();
            footer = footer
                .child(
                    Button::new("s3-copy")
                        .compact()
                        .ghost()
                        .icon(IconName::Copy)
                        .tooltip("Copy key")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(key.clone()));
                            this.status_notice = "Copied object key".into();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("s3-open")
                        .compact()
                        .ghost()
                        .label(if media { "Play" } else { "Open" })
                        .tooltip("Open selected item • Enter")
                        .disabled(b.busy)
                        .on_click(cx.listener(|this, _, w, cx| this.open_file(w, cx))),
                );
        }
        footer = footer
            .child(
                Button::new("s3-prev")
                    .compact()
                    .ghost()
                    .icon(IconName::ChevronLeft)
                    .tooltip(if b.truncated_history && b.cursors.len() == 1 {
                        "History limit reached. Refresh for the first page."
                    } else {
                        "Previous page • Page Up"
                    })
                    .disabled(
                        b.busy
                            || b.cursors.is_empty()
                            || (b.truncated_history && b.cursors.len() == 1),
                    )
                    .on_click(
                        cx.listener(|this, _, w, cx| this.navigate_files(Move::Previous, w, cx)),
                    ),
            )
            .child(
                Button::new("s3-next")
                    .compact()
                    .ghost()
                    .icon(IconName::ChevronRight)
                    .tooltip("Next page • Page Down")
                    .disabled(b.busy || b.listing.next.is_none())
                    .on_click(cx.listener(|this, _, w, cx| this.navigate_files(Move::Next, w, cx))),
            );
        if count == 0 {
            let message = if b.busy {
                "Loading folder…"
            } else if b.error.is_some() {
                "Refresh to try again"
            } else if b.listing.next.is_some() {
                "Continue to the next page"
            } else {
                "No objects in this folder"
            };
            return pane
                .child(
                    v_flex()
                        .flex_1()
                        .justify_center()
                        .items_center()
                        .text_color(theme.text_muted)
                        .child(message),
                )
                .child(footer)
                .into_any_element();
        }
        pane.child(
            h_flex()
                .h(px(26.))
                .px_3()
                .gap_2()
                .text_xs()
                .text_color(theme.text_muted)
                .child(div().flex_1().child("Name"))
                .child(div().w(px(82.)).child("Size"))
                .when(wide, |h| h.child(div().w(px(135.)).child("Modified · UTC"))),
        )
        .child(
            gpui::uniform_list(
                "object-files",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    let Some(b) = &this.files else {
                        return Vec::new();
                    };
                    let theme = &this.theme;
                    let prefix_len = b.root.len() + b.folder.len();
                    range
                        .filter_map(|i| {
                            let e = b.listing.entries.get(i)?;
                            let suffix = e.key.get(prefix_len..)?;
                            let name = if suffix.is_empty() {
                                e.key.rsplit('/').next()?
                            } else {
                                suffix
                            }
                            .to_owned();
                            let media = !e.folder && media::mime(&name).is_some();
                            Some(
                                h_flex()
                                    .id(("object", i))
                                    .w_full()
                                    .h(px(29.))
                                    .px_3()
                                    .gap_2()
                                    .cursor_pointer()
                                    .overflow_hidden()
                                    .when(i == b.selected, |row| row.bg(theme.accent.opacity(0.2)))
                                    .when(i != b.selected, |row| {
                                        row.hover(|s| s.bg(theme.bg_elevated))
                                    })
                                    .child(
                                        Icon::new(if e.folder {
                                            IconName::Folder
                                        } else if media {
                                            IconName::Play
                                        } else {
                                            IconName::File
                                        })
                                        .size(px(14.))
                                        .text_color(
                                            if e.folder {
                                                theme.accent
                                            } else {
                                                theme.text_secondary
                                            },
                                        ),
                                    )
                                    .child(div().min_w_0().flex_1().truncate().child(name))
                                    .child(
                                        div()
                                            .w(px(82.))
                                            .text_xs()
                                            .text_color(theme.text_secondary)
                                            .child(e.size.map(display_size).unwrap_or_default()),
                                    )
                                    .when(wide, |row| {
                                        row.child(
                                            div()
                                                .w(px(135.))
                                                .text_xs()
                                                .text_color(theme.text_secondary)
                                                .child(e.modified.clone()),
                                        )
                                    })
                                    .on_click(cx.listener(
                                        move |this, evt: &gpui::ClickEvent, w, cx| {
                                            if let Some(b) = &mut this.files
                                                && !b.busy
                                                && i < b.listing.entries.len()
                                            {
                                                b.selected = i;
                                                this.file_focus.focus(w);
                                                if evt.click_count() >= 2 {
                                                    this.open_file(w, cx);
                                                }
                                                this.refresh_files(cx);
                                            }
                                        },
                                    )),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(b.scroll.clone())
            .flex_1()
            .min_h_0()
            .w_full(),
        )
        .child(footer)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn navigation_preserves_opaque_folder_names() {
        assert_eq!(parent("photos/日本/"), "photos/");
        assert_eq!(parent("a//b/"), "a//");
        assert_eq!(parent("images/"), "");
        assert_eq!(parent(""), "");
    }
    #[test]
    fn only_complete_utf8_sequences_are_shown() {
        assert_eq!(decode_text(b"test\xe2\x82", true).unwrap(), "test");
        assert!(decode_text(b"\xff", true).is_err());
        assert!(decode_text(b"\x00", false).is_err());
    }
    #[test]
    fn limited_image_decode_rejects_bad_or_excessive_input() {
        assert!(decode_image(vec![0; 16]).is_err());
        let mut bytes = Vec::new();
        image::DynamicImage::new_rgba8(3, 2)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        assert!(matches!(
            decode_image(bytes),
            Ok(Opened::Image(Raster {
                width: 3,
                height: 2,
                ..
            }))
        ));
    }
}
