//! Preview panel: images, PDFs, videos (first frame), text files and details.
//!
//! Decoding and file reads happen on worker threads; results carry a
//! generation number so replies for an old selection are discarded.

use std::cell::{Cell, RefCell};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use gio::prelude::*;
use gtk::gdk;
use gtk::glib;
use gtk4 as gtk;
use libadwaita::prelude::*;

use crate::format;
use crate::model3d::{self, ModelFormat};
use crate::window::WindowState;

const IMAGE_MAX_BYTES: u64 = 32 * 1024 * 1024;
const IMAGE_MAX_DIM: i32 = 512;
const TEXT_MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const TEXT_READ_BYTES: u64 = 256 * 1024;
const PDF_MAX_BYTES: u64 = 200 * 1024 * 1024;
const MEDIA_TIMEOUT: Duration = Duration::from_secs(12);

enum LoadResult {
    Image {
        generation: u64,
        result: Result<(i32, i32, Vec<u8>), String>,
    },
    Text {
        generation: u64,
        result: Result<(String, bool), String>,
    },
    /// PDF page render or video first frame, plus a caption line.
    Media {
        generation: u64,
        result: Result<(i32, i32, Vec<u8>, String), String>,
    },
}

struct Inner {
    generation: Cell<u64>,
    stack: gtk::Stack,
    title: gtk::Label,
    picture: gtk::Picture,
    image_note: gtk::Label,
    text_view: gtk::TextView,
    text_note: gtk::Label,
    info_icon: gtk::Image,
    info_name: gtk::Label,
    info_type: gtk::Label,
    info_size: gtk::Label,
    info_modified: gtk::Label,
    info_permissions: gtk::Label,
    info_path: gtk::Label,
    info_extra: gtk::Label,
    pending: RefCell<Option<Receiver<LoadResult>>>,
    polling: Cell<bool>,
    last_single: RefCell<Option<(gio::FileInfo, gio::File)>>,
}

pub struct PreviewPanel {
    pub root: gtk::Box,
    inner: Rc<Inner>,
}

fn kv_row(key: &str, value: &gtk::Label) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let key_label = gtk::Label::new(Some(key));
    key_label.set_xalign(0.0);
    key_label.set_valign(gtk::Align::Start);
    key_label.add_css_class("dim-label");
    key_label.set_size_request(86, -1);
    value.set_xalign(0.0);
    value.set_hexpand(true);
    value.set_wrap(true);
    value.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    value.set_selectable(true);
    row.append(&key_label);
    row.append(value);
    row
}

fn centered_page(child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let wrapper = gtk::Box::new(gtk::Orientation::Vertical, 0);
    wrapper.set_halign(gtk::Align::Center);
    wrapper.set_valign(gtk::Align::Center);
    wrapper.set_hexpand(true);
    wrapper.set_vexpand(true);
    wrapper.set_margin_top(24);
    wrapper.set_margin_bottom(24);
    wrapper.set_margin_start(16);
    wrapper.set_margin_end(16);
    wrapper.append(child);
    wrapper
}

impl PreviewPanel {
    pub fn new(window: Rc<WindowState>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("preview-panel");
        root.set_size_request(280, -1);
        root.set_hexpand(false);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        header.add_css_class("preview-header");
        header.set_margin_start(12);
        header.set_margin_end(6);
        header.set_margin_top(6);
        header.set_margin_bottom(6);
        let title = gtk::Label::new(Some("Preview"));
        title.set_xalign(0.0);
        title.set_hexpand(true);
        title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        title.add_css_class("heading");
        let close_btn = gtk::Button::from_icon_name("window-close-symbolic");
        close_btn.set_tooltip_text(Some("Close Preview (Esc)"));
        close_btn.add_css_class("flat");
        close_btn.set_valign(gtk::Align::Center);
        {
            let window = window.clone();
            close_btn.connect_clicked(move |_| window.activate("toggle-preview"));
        }
        header.append(&title);
        header.append(&close_btn);
        root.append(&header);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        let stack = gtk::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(120);

        // Empty page.
        let empty_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let empty_icon = gtk::Image::from_icon_name("preview-symbolic");
        empty_icon.set_pixel_size(48);
        empty_icon.add_css_class("dim-label");
        let empty_label = gtk::Label::new(Some("Select a file to preview"));
        empty_label.add_css_class("dim-label");
        empty_label.set_wrap(true);
        empty_label.set_justify(gtk::Justification::Center);
        empty_box.append(&empty_icon);
        empty_box.append(&empty_label);
        stack.add_named(&centered_page(&empty_box), Some("empty"));

        // Loading page.
        let loading_box = gtk::Box::new(gtk::Orientation::Vertical, 10);
        let spinner = gtk::Spinner::new();
        spinner.set_size_request(28, 28);
        spinner.start();
        let loading_label = gtk::Label::new(Some("Loading preview…"));
        loading_label.add_css_class("dim-label");
        loading_box.append(&spinner);
        loading_box.append(&loading_label);
        stack.add_named(&centered_page(&loading_box), Some("loading"));

        // Image page (also used for rendered PDF pages and video frames).
        let image_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let picture = gtk::Picture::new();
        picture.set_content_fit(gtk::ContentFit::Contain);
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        picture.set_margin_top(6);
        picture.set_margin_bottom(6);
        picture.set_margin_start(6);
        picture.set_margin_end(6);
        let image_note = gtk::Label::new(None);
        image_note.add_css_class("dim-label");
        image_note.add_css_class("caption");
        image_note.set_margin_start(10);
        image_note.set_margin_end(10);
        image_note.set_margin_bottom(8);
        image_note.set_visible(false);
        image_box.append(&picture);
        image_box.append(&image_note);
        stack.add_named(&image_box, Some("image"));

        // Text page.
        let text_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let text_scroll = gtk::ScrolledWindow::new();
        text_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        text_scroll.set_hexpand(true);
        text_scroll.set_vexpand(true);
        let text_view = gtk::TextView::new();
        text_view.set_editable(false);
        text_view.set_cursor_visible(false);
        text_view.set_wrap_mode(gtk::WrapMode::Char);
        text_view.set_left_margin(10);
        text_view.set_right_margin(10);
        text_view.set_top_margin(8);
        text_view.set_bottom_margin(8);
        text_view.add_css_class("tandem-preview-text");
        text_scroll.set_child(Some(&text_view));
        let text_note = gtk::Label::new(None);
        text_note.add_css_class("dim-label");
        text_note.add_css_class("caption");
        text_note.set_xalign(0.0);
        text_note.set_margin_start(10);
        text_note.set_margin_end(10);
        text_note.set_margin_top(4);
        text_note.set_margin_bottom(8);
        text_note.set_visible(false);
        text_box.append(&text_scroll);
        text_box.append(&text_note);
        stack.add_named(&text_box, Some("text"));

        // Info page.
        let info_scroll = gtk::ScrolledWindow::new();
        info_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        info_scroll.set_hexpand(true);
        info_scroll.set_vexpand(true);
        let info_box = gtk::Box::new(gtk::Orientation::Vertical, 10);
        info_box.set_margin_top(16);
        info_box.set_margin_bottom(16);
        info_box.set_margin_start(14);
        info_box.set_margin_end(14);
        let info_icon = gtk::Image::new();
        info_icon.set_pixel_size(72);
        info_icon.set_halign(gtk::Align::Center);
        let info_name = gtk::Label::new(None);
        info_name.set_wrap(true);
        info_name.set_justify(gtk::Justification::Center);
        info_name.set_xalign(0.5);
        info_name.add_css_class("title-5");
        info_name.set_selectable(true);
        info_box.append(&info_icon);
        info_box.append(&info_name);
        let info_type = gtk::Label::new(None);
        let info_size = gtk::Label::new(None);
        let info_modified = gtk::Label::new(None);
        let info_permissions = gtk::Label::new(None);
        let info_path = gtk::Label::new(None);
        let info_extra = gtk::Label::new(None);
        info_box.append(&kv_row("Type", &info_type));
        info_box.append(&kv_row("Size", &info_size));
        info_box.append(&kv_row("Modified", &info_modified));
        info_box.append(&kv_row("Permissions", &info_permissions));
        info_box.append(&kv_row("Location", &info_path));
        info_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        info_extra.set_wrap(true);
        info_extra.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        info_extra.set_xalign(0.0);
        info_extra.set_selectable(true);
        info_extra.add_css_class("dim-label");
        info_box.append(&info_extra);
        info_scroll.set_child(Some(&info_box));
        stack.add_named(&info_scroll, Some("info"));

        let clamp = libadwaita::Clamp::new();
        clamp.set_maximum_size(340);
        clamp.set_tightening_threshold(300);
        clamp.set_child(Some(&stack));
        root.append(&clamp);

        let inner = Rc::new(Inner {
            generation: Cell::new(0),
            stack,
            title,
            picture,
            image_note,
            text_view,
            text_note,
            info_icon,
            info_name,
            info_type,
            info_size,
            info_modified,
            info_permissions,
            info_path,
            info_extra,
            pending: RefCell::new(None),
            polling: Cell::new(false),
            last_single: RefCell::new(None),
        });

        Rc::new(PreviewPanel { root, inner })
    }

    fn set_title(&self, text: &str) {
        self.inner.title.set_text(text);
    }

    /// Visible stack page (for tests): "image", "text", "info", "loading", "empty".
    pub fn current_page(&self) -> Option<String> {
        self.inner.stack.visible_child_name().map(|s| s.to_string())
    }

    /// Caption shown under the image page (PDF / video summaries).
    pub fn image_caption(&self) -> String {
        self.inner.image_note.text().to_string()
    }

    /// Refresh the preview for the current selection.
    pub fn show_items(self: &Rc<Self>, items: &[(gio::FileInfo, gio::File)]) {
        let inner = &self.inner;
        let generation = inner.generation.get() + 1;
        inner.generation.set(generation);
        inner.pending.replace(None);
        inner.last_single.replace(None);

        match items.len() {
            0 => {
                self.set_title("Preview");
                inner.stack.set_visible_child_name("empty");
            }
            1 => {
                let (info, file) = &items[0];
                let name = info.display_name().to_string();
                self.set_title(&name);
                inner
                    .last_single
                    .replace(Some((info.clone(), file.clone())));
                if info.file_type() == gio::FileType::Directory {
                    inner.show_info(None);
                    return;
                }
                let content_type = info
                    .content_type()
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let size = format::file_size(info);
                if content_type.starts_with("image/") {
                    if size > IMAGE_MAX_BYTES {
                        inner.show_info(Some(&format!(
                            "Image is too large to preview ({})",
                            format::human_size(size)
                        )));
                        return;
                    }
                    match file.path() {
                        Some(path) => {
                            inner.stack.set_visible_child_name("loading");
                            self.load_image(generation, path);
                        }
                        None => inner.show_info(Some("Preview is not available for remote files")),
                    }
                    return;
                }
                if is_pdf(info) {
                    if size > PDF_MAX_BYTES {
                        inner.show_info(Some(&format!(
                            "PDF is too large to preview ({})",
                            format::human_size(size)
                        )));
                        return;
                    }
                    match file.path() {
                        Some(path) => {
                            inner.stack.set_visible_child_name("loading");
                            self.load_pdf(generation, path);
                        }
                        None => inner.show_info(Some("Preview is not available for remote files")),
                    }
                    return;
                }
                if is_video(info) {
                    match file.path() {
                        Some(path) => {
                            inner.stack.set_visible_child_name("loading");
                            self.load_video(generation, path);
                        }
                        None => inner.show_info(Some("Preview is not available for remote files")),
                    }
                    return;
                }
                if let Some(format) = is_model3d(info) {
                    if size > model3d::MODEL_MAX_BYTES {
                        inner.show_info(Some(&format!(
                            "Model is too large to preview ({})",
                            format::human_size(size)
                        )));
                        return;
                    }
                    match file.path() {
                        Some(path) => {
                            inner.stack.set_visible_child_name("loading");
                            self.load_model3d(generation, path, format);
                        }
                        None => inner.show_info(Some("Preview is not available for remote files")),
                    }
                    return;
                }
                if is_text_file(info) {
                    if size > TEXT_MAX_FILE_BYTES {
                        inner.show_info(Some(&format!(
                            "Text file is too large to preview ({})",
                            format::human_size(size)
                        )));
                        return;
                    }
                    match file.path() {
                        Some(path) => {
                            inner.stack.set_visible_child_name("loading");
                            self.load_text(generation, path, size);
                        }
                        None => inner.show_info(Some("Preview is not available for remote files")),
                    }
                    return;
                }
                inner.show_info(Some("No preview available"));
            }
            n => {
                self.set_title(&format!("{n} Items Selected"));
                let mut total: u64 = 0;
                for (info, _) in items {
                    if info.file_type() != gio::FileType::Directory {
                        total += format::file_size(info);
                    }
                }
                inner
                    .info_icon
                    .set_icon_name(Some("emblem-documents-symbolic"));
                inner.info_name.set_text(&format!("{n} items selected"));
                inner.info_type.set_text("—");
                inner.info_size.set_text(&format::human_size(total));
                inner.info_modified.set_text("—");
                inner.info_permissions.set_text("—");
                inner.info_path.set_text("—");
                inner.info_extra.set_text("");
                inner.stack.set_visible_child_name("info");
            }
        }
    }

    fn load_text(self: &Rc<Self>, generation: u64, path: std::path::PathBuf, file_size: u64) {
        let (tx, rx) = mpsc::channel();
        self.inner.pending.replace(Some(rx));
        std::thread::spawn(move || {
            let result = (|| -> Result<(String, bool), String> {
                let file = fs::File::open(&path).map_err(|e| format!("Couldn't read file: {e}"))?;
                let mut buf = Vec::new();
                file.take(TEXT_READ_BYTES)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("Couldn't read file: {e}"))?;
                if buf.contains(&0) {
                    return Err("No preview available".to_string());
                }
                let truncated = file_size > buf.len() as u64;
                Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
            })();
            let _ = tx.send(LoadResult::Text { generation, result });
        });
        self.start_polling();
    }

    fn load_image(self: &Rc<Self>, generation: u64, path: std::path::PathBuf) {
        let (tx, rx) = mpsc::channel();
        self.inner.pending.replace(Some(rx));
        std::thread::spawn(move || {
            let result = decode_pixbuf_file(&path, IMAGE_MAX_DIM);
            let _ = tx.send(LoadResult::Image { generation, result });
        });
        self.start_polling();
    }

    fn load_pdf(self: &Rc<Self>, generation: u64, path: std::path::PathBuf) {
        let (tx, rx) = mpsc::channel();
        self.inner.pending.replace(Some(rx));
        std::thread::spawn(move || {
            let result = (|| -> Result<(i32, i32, Vec<u8>, String), String> {
                let prefix = media_temp_path("pdf");
                let out = with_png_suffix(&prefix);
                let mut cmd = Command::new("pdftocairo");
                cmd.args([
                    "-png",
                    "-f",
                    "1",
                    "-l",
                    "1",
                    "-scale-to",
                    "1024",
                    "-singlefile",
                ]);
                let status = run_tool(
                    &mut cmd,
                    Some(&path),
                    Some(&prefix),
                    MEDIA_TIMEOUT,
                    "PDF preview needs pdftocairo (install poppler-utils)",
                )?;
                if !status {
                    let _ = fs::remove_file(&out);
                    return Err("Couldn't render the first PDF page".to_string());
                }
                let decoded = decode_pixbuf_file(&out, IMAGE_MAX_DIM);
                let _ = fs::remove_file(&out);
                let (w, h, pixels) = decoded?;
                Ok((w, h, pixels, "PDF — page 1".to_string()))
            })();
            let _ = tx.send(LoadResult::Media { generation, result });
        });
        self.start_polling();
    }

    fn load_model3d(
        self: &Rc<Self>,
        generation: u64,
        path: std::path::PathBuf,
        format: ModelFormat,
    ) {
        let (tx, rx) = mpsc::channel();
        self.inner.pending.replace(Some(rx));
        std::thread::spawn(move || {
            let result =
                model3d::render_preview(&path, format, model3d::THUMB_WIDTH, model3d::THUMB_HEIGHT);
            let _ = tx.send(LoadResult::Media { generation, result });
        });
        self.start_polling();
    }

    fn load_video(self: &Rc<Self>, generation: u64, path: std::path::PathBuf) {
        let (tx, rx) = mpsc::channel();
        self.inner.pending.replace(Some(rx));
        std::thread::spawn(move || {
            let result = (|| -> Result<(i32, i32, Vec<u8>, String), String> {
                // gst-launch joins its argv into a pipeline description, so
                // feed it a space-free symlink inside the cache directory.
                let link = media_temp_path("video-in");
                let _ = fs::remove_file(&link);
                std::os::unix::fs::symlink(&path, &link)
                    .map_err(|e| format!("Couldn't prepare video preview: {e}"))?;
                let out = media_temp_path("video-frame.png");
                let location_in = format!("location={}", link.display());
                let location_out = format!("location={}", out.display());
                let mut cmd = Command::new("gst-launch-1.0");
                cmd.args([
                    "-q",
                    "filesrc",
                    location_in.as_str(),
                    "!",
                    "decodebin",
                    "!",
                    "videoconvert",
                    "!",
                    "pngenc",
                    "snapshot=true",
                    "!",
                    "filesink",
                    location_out.as_str(),
                ]);
                let ok = run_tool(
                    &mut cmd,
                    None,
                    None,
                    MEDIA_TIMEOUT,
                    "Video preview needs GStreamer (gst-launch-1.0)",
                );
                let caption = probe_video_caption(&link);
                let _ = fs::remove_file(&link);
                let ok = ok?;
                if !ok {
                    let _ = fs::remove_file(&out);
                    return Err("Couldn't decode a video frame".to_string());
                }
                let decoded = decode_pixbuf_file(&out, IMAGE_MAX_DIM);
                let _ = fs::remove_file(&out);
                let (w, h, pixels) = decoded?;
                Ok((w, h, pixels, caption))
            })();
            let _ = tx.send(LoadResult::Media { generation, result });
        });
        self.start_polling();
    }

    fn start_polling(self: &Rc<Self>) {
        if self.inner.polling.get() {
            return;
        }
        self.inner.polling.set(true);
        let inner = self.inner.clone();
        glib::timeout_add_local(Duration::from_millis(20), move || {
            let outcome = match inner.pending.borrow().as_ref().map(|rx| rx.try_recv()) {
                None => (None, false),
                Some(Ok(msg)) => (Some(msg), true),
                Some(Err(TryRecvError::Empty)) => (None, true),
                Some(Err(TryRecvError::Disconnected)) => (None, false),
            };
            let (msg, keep_going) = outcome;
            if let Some(msg) = msg {
                inner.pending.borrow_mut().take();
                inner.apply_result(msg);
            }
            if keep_going && inner.pending.borrow().is_some() {
                glib::ControlFlow::Continue
            } else {
                inner.polling.set(false);
                glib::ControlFlow::Break
            }
        });
    }
}

fn is_text_file(info: &gio::FileInfo) -> bool {
    let content_type = info
        .content_type()
        .map(|s| s.to_string())
        .unwrap_or_default();
    if content_type.starts_with("text/") {
        return true;
    }
    if matches!(
        content_type.as_str(),
        "application/json"
            | "application/xml"
            | "application/javascript"
            | "application/x-shellscript"
            | "application/toml"
            | "application/yaml"
            | "application/x-yaml"
            | "application/x-desktop"
            | "application/x-m4"
            | "image/svg+xml"
            | "inode/x-empty"
    ) {
        return true;
    }
    let name = info.name().to_string_lossy().to_lowercase();
    const EXTS: &[&str] = &[
        "txt",
        "md",
        "rst",
        "json",
        "toml",
        "yaml",
        "yml",
        "ini",
        "cfg",
        "conf",
        "csv",
        "tsv",
        "log",
        "sh",
        "bash",
        "zsh",
        "rs",
        "py",
        "js",
        "ts",
        "tsx",
        "jsx",
        "c",
        "h",
        "cpp",
        "hpp",
        "cc",
        "css",
        "html",
        "htm",
        "xml",
        "glsl",
        "vert",
        "frag",
        "lua",
        "gd",
        "cmake",
        "mk",
        "gitignore",
        "editorconfig",
        "desktop",
        "service",
        "yml",
        "lock",
        "env",
    ];
    name.rsplit('.')
        .next()
        .map(|ext| EXTS.contains(&ext) && name.contains('.'))
        .unwrap_or(false)
}

impl Inner {
    fn show_info(&self, note: Option<&str>) {
        let Some((info, file)) = self.last_single.borrow().clone() else {
            self.stack.set_visible_child_name("empty");
            return;
        };
        if let Some(icon) = info.icon() {
            self.info_icon.set_from_gicon(&icon);
        } else {
            self.info_icon
                .set_icon_name(Some(if info.file_type() == gio::FileType::Directory {
                    "folder-symbolic"
                } else {
                    "text-x-generic-symbolic"
                }));
        }
        self.info_name.set_text(&info.display_name());
        let type_text = if info.file_type() == gio::FileType::Directory {
            "Folder".to_string()
        } else {
            info.content_type()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "Unknown".to_string())
        };
        self.info_type.set_text(&type_text);
        self.info_size
            .set_text(&if info.file_type() == gio::FileType::Directory {
                "—".to_string()
            } else {
                format::human_size(format::file_size(&info))
            });
        let mtime = info.attribute_uint64("time::modified") as i64;
        self.info_modified.set_text(&format::format_mtime(mtime));
        let mode = info.attribute_uint32("unix::mode");
        self.info_permissions.set_text(&format::format_mode(
            mode,
            info.file_type() == gio::FileType::Directory,
            info.is_symlink(),
        ));
        self.info_path.set_text(&match file.path() {
            Some(p) => format::shorten_home(&p),
            None => file.uri().to_string(),
        });
        let mut extra_parts: Vec<String> = Vec::new();
        if let Some(note) = note
            && !note.is_empty()
            && note != "No preview available"
        {
            extra_parts.push(note.to_string());
        }
        if info.is_symlink()
            && let Some(target) = info.symlink_target()
        {
            extra_parts.push(format!("Links to {}", target.display()));
        }
        if note == Some("No preview available") {
            extra_parts.push("No preview available".to_string());
        }
        self.info_extra.set_text(&extra_parts.join("\n"));
        self.stack.set_visible_child_name("info");
    }

    fn apply_result(&self, msg: LoadResult) {
        match msg {
            LoadResult::Text { generation, result } => {
                if generation != self.generation.get() {
                    return;
                }
                match result {
                    Ok((text, truncated)) => {
                        self.text_view.buffer().set_text(&text);
                        if truncated {
                            let file_size = self
                                .last_single
                                .borrow()
                                .as_ref()
                                .map(|(info, _)| format::file_size(info))
                                .unwrap_or(0);
                            self.text_note.set_text(&format!(
                                "Showing the first {} of {}",
                                format::human_size(TEXT_READ_BYTES),
                                format::human_size(file_size)
                            ));
                            self.text_note.set_visible(true);
                        } else {
                            self.text_note.set_visible(false);
                        }
                        self.stack.set_visible_child_name("text");
                    }
                    Err(note) => {
                        let note = if note == "No preview available" {
                            None
                        } else {
                            Some(note.as_str())
                        };
                        self.show_info(note);
                    }
                }
            }
            LoadResult::Image { generation, result } => {
                if generation != self.generation.get() {
                    return;
                }
                match result {
                    Ok((width, height, pixels)) => {
                        self.show_picture(width, height, pixels, None);
                    }
                    Err(note) => {
                        let note = if note == "No preview available" {
                            None
                        } else {
                            Some(note.as_str())
                        };
                        self.show_info(note);
                    }
                }
            }
            LoadResult::Media { generation, result } => {
                if generation != self.generation.get() {
                    return;
                }
                match result {
                    Ok((width, height, pixels, caption)) => {
                        self.show_picture(width, height, pixels, Some(&caption));
                    }
                    Err(note) => {
                        let note = if note == "No preview available" {
                            None
                        } else {
                            Some(note.as_str())
                        };
                        self.show_info(note);
                    }
                }
            }
        }
    }

    fn show_picture(&self, width: i32, height: i32, pixels: Vec<u8>, caption: Option<&str>) {
        let bytes = glib::Bytes::from_owned(pixels);
        let texture = gdk::MemoryTexture::new(
            width,
            height,
            gdk::MemoryFormat::R8g8b8a8,
            &bytes,
            (width as usize) * 4,
        );
        self.picture.set_paintable(Some(&texture));
        match caption {
            Some(text) if !text.is_empty() => {
                self.image_note.set_text(text);
                self.image_note.set_visible(true);
            }
            _ => {
                self.image_note.set_text("");
                self.image_note.set_visible(false);
            }
        }
        self.stack.set_visible_child_name("image");
    }
}

fn decode_pixbuf_file(path: &Path, max_dim: i32) -> Result<(i32, i32, Vec<u8>), String> {
    let pixbuf =
        gdk_pixbuf::Pixbuf::from_file(path).map_err(|e| format!("Couldn't decode image: {e}"))?;
    let (w, h) = (pixbuf.width(), pixbuf.height());
    let pixbuf = if w > max_dim || h > max_dim {
        let scale = (max_dim as f64 / w.max(h) as f64).min(1.0);
        let nw = ((w as f64 * scale).round() as i32).max(1);
        let nh = ((h as f64 * scale).round() as i32).max(1);
        pixbuf
            .scale_simple(nw, nh, gdk_pixbuf::InterpType::Bilinear)
            .ok_or_else(|| "Couldn't scale image".to_string())?
    } else {
        pixbuf
    };
    let pixbuf = if !pixbuf.has_alpha() {
        pixbuf
            .add_alpha(false, 0, 0, 0)
            .map_err(|_| "Couldn't convert image".to_string())?
    } else {
        pixbuf
    };
    if pixbuf.bits_per_sample() != 8 || pixbuf.n_channels() != 4 {
        return Err("No preview available".to_string());
    }
    let bytes = pixbuf
        .pixel_bytes()
        .ok_or_else(|| "No preview available".to_string())?;
    Ok((pixbuf.width(), pixbuf.height(), bytes.as_ref().to_vec()))
}

fn media_temp_path(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = glib::user_cache_dir().join("tandem-preview");
    if fs::create_dir_all(&dir).is_err() {
        let fallback = std::env::temp_dir().join("tandem-preview");
        let _ = fs::create_dir_all(&fallback);
        return fallback.join(format!("{tag}-{}-{seq}", std::process::id()));
    }
    dir.join(format!("{tag}-{}-{seq}", std::process::id()))
}

fn with_png_suffix(prefix: &Path) -> PathBuf {
    let mut os = prefix.as_os_str().to_os_string();
    os.push(".png");
    PathBuf::from(os)
}

/// Run a helper tool with a timeout. `tail_a`/`tail_b` are appended to the
/// argument list when provided (pdftocairo input and output prefix).
fn run_tool(
    base: &mut Command,
    tail_a: Option<&Path>,
    tail_b: Option<&Path>,
    timeout: Duration,
    missing_message: &str,
) -> Result<bool, String> {
    if let Some(a) = tail_a {
        base.arg(a);
    }
    if let Some(b) = tail_b {
        base.arg(b);
    }
    base.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = match base.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(missing_message.to_string());
        }
        Err(err) => return Err(format!("Couldn't start preview helper: {err}")),
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.success()),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("Preview timed out".to_string());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => return Err(format!("Preview helper failed: {err}")),
        }
    }
}

fn probe_video_caption(input: &Path) -> String {
    let output = Command::new("gst-discoverer-1.0")
        .arg(input)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match output {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            parse_video_caption(&text).unwrap_or_else(|| "Video preview".to_string())
        }
        _ => "Video preview".to_string(),
    }
}

fn parse_video_caption(text: &str) -> Option<String> {
    let mut duration: Option<String> = None;
    let mut width: Option<i64> = None;
    let mut height: Option<i64> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Duration:") {
            let raw = rest.trim();
            let hms = raw.split_whitespace().next().unwrap_or(raw);
            let parts: Vec<&str> = hms.split(':').collect();
            if parts.len() == 3 {
                let h = parts[0].parse::<u64>().ok()?;
                let m = parts[1].parse::<u64>().ok()?;
                let s = parts[2]
                    .split('.')
                    .next()
                    .unwrap_or("0")
                    .parse::<u64>()
                    .ok()?;
                duration = Some(if h > 0 {
                    format!("{h}:{m:02}:{s:02}")
                } else {
                    format!("{m}:{s:02}")
                });
            }
        } else if let Some(rest) = line.strip_prefix("Width:") {
            width = rest.trim().split([',', ' ']).next()?.parse().ok();
        } else if let Some(rest) = line.strip_prefix("Height:") {
            height = rest.trim().split([',', ' ']).next()?.parse().ok();
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if let (Some(w), Some(h)) = (width, height) {
        parts.push(format!("{w}×{h}"));
    }
    if let Some(d) = duration {
        parts.push(d);
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("Video · {}", parts.join(" · ")))
    }
}

/// Recognise GLB, OBJ and FBX by extension (content-type sniffing for OBJ is
/// unreliable because text/plain would otherwise win over the 3D renderer).
fn is_model3d(info: &gio::FileInfo) -> Option<ModelFormat> {
    let name = info.name();
    let name = name.to_string_lossy();
    let path = std::path::Path::new(name.as_ref());
    ModelFormat::from_path(path)
}

fn is_pdf(info: &gio::FileInfo) -> bool {
    let content_type = info
        .content_type()
        .map(|s| s.to_string())
        .unwrap_or_default();
    content_type == "application/pdf"
        || info
            .name()
            .to_string_lossy()
            .to_lowercase()
            .ends_with(".pdf")
}

fn is_video(info: &gio::FileInfo) -> bool {
    let content_type = info
        .content_type()
        .map(|s| s.to_string())
        .unwrap_or_default();
    if content_type.starts_with("video/") {
        return true;
    }
    let name = info.name().to_string_lossy().to_lowercase();
    const EXTS: &[&str] = &[
        "mp4", "m4v", "mkv", "webm", "mov", "avi", "ogv", "3gp", "flv", "mpg", "mpeg", "wmv",
    ];
    name.rsplit('.')
        .next()
        .map(|ext| name.contains('.') && EXTS.contains(&ext))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gst_discoverer_summary() {
        let sample = "Analyzing file:///tmp/x.mp4\n\nDone discovering file:///tmp/x.mp4\n\nTopology:\n  container: Quicktime\n    video: H.264\n\nProperties:\n  Duration: 0:00:12.345000000\n  Seekable: yes\n  Video: H.264\n    Width: 640\n    Height: 360\n    Frame rate: 30/1\n";
        assert_eq!(
            parse_video_caption(sample).as_deref(),
            Some("Video · 640×360 · 0:12")
        );
        assert_eq!(parse_video_caption("no properties here"), None);
    }
}
