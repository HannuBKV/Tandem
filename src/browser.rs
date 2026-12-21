//! The browser: directory model, filtering, sorting, list/grid views, history,
//! breadcrumbs data and all navigation behaviour of one tab.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Duration;

use gio::prelude::*;
use gtk::gdk;
use gtk::glib;
use gtk4 as gtk;
use libadwaita::prelude::*;

use crate::filter::{SortEntry, SortKey, SortSpec, cmp_entries, matches_filter};
use crate::flat::FlatEntry;
use crate::flat_ui::FlatPage;
use crate::format::{self, Crumb};
use crate::gitstatus::{self, GitMark, GitStatus};
use crate::location::LocationTarget;
use crate::preview::PreviewPanel;
use crate::search::SearchMatch;
use crate::search_ui::ContentSearch;
use crate::session::{TabSession, ViewMode};
use crate::thumbs::{self, DecodedThumb};
use crate::window::WindowState;

const ATTRS: &str =
    "standard::*,standard::file,time::modified,time::modified-usec,unix::mode,access::can-read";

const GRID_THUMB_SIZE: i32 = 72;
const MAX_CONCURRENT_THUMBS: usize = 3;
const MAX_CACHED_THUMBS: usize = 2048;

type ThumbKey = (u64, u64);
type ThumbMsg = (PathBuf, ThumbKey, Result<DecodedThumb, String>);

enum ThumbState {
    Pending,
    Ready(gdk::MemoryTexture),
    Failed,
}

struct ThumbEntry {
    key: ThumbKey,
    state: ThumbState,
}

struct ThumbJob {
    path: PathBuf,
    key: ThumbKey,
    size: i32,
}

struct ThumbInner {
    cache: HashMap<PathBuf, ThumbEntry>,
    queue: VecDeque<ThumbJob>,
    active: usize,
    /// Bound grid cells per image path so finished thumbnails can update the
    /// visible widget directly (no model rebind needed).
    targets: HashMap<PathBuf, Vec<(ThumbKey, glib::WeakRef<gtk::Image>)>>,
    /// Current (path, key) each Image widget is bound to; guards recycled cells.
    bindings: HashMap<usize, (PathBuf, ThumbKey)>,
}

/// Shared grid-thumbnail cache + queued decoder workers. All methods are called
/// on the GTK main thread; decoding itself happens on worker threads and sends
/// results back through the Browser's receiver.
#[derive(Clone)]
struct ThumbService {
    inner: Rc<RefCell<ThumbInner>>,
    tx: Sender<ThumbMsg>,
}

impl ThumbService {
    fn new(tx: Sender<ThumbMsg>) -> Self {
        ThumbService {
            inner: Rc::new(RefCell::new(ThumbInner {
                cache: HashMap::new(),
                queue: VecDeque::new(),
                active: 0,
                targets: HashMap::new(),
                bindings: HashMap::new(),
            })),
            tx,
        }
    }

    fn clear(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.cache.clear();
        inner.queue.clear();
        inner.targets.clear();
        inner.bindings.clear();
    }

    fn clear_binding(&self, image: &gtk::Image) {
        self.inner
            .borrow_mut()
            .bindings
            .remove(&(image.as_ptr() as usize));
    }

    fn register_image(&self, image: &gtk::Image, path: &Path, key: ThumbKey) {
        let mut inner = self.inner.borrow_mut();
        inner
            .bindings
            .insert(image.as_ptr() as usize, (path.to_path_buf(), key));
        let targets = inner.targets.entry(path.to_path_buf()).or_default();
        targets.retain(|(_, weak)| weak.upgrade().is_some());
        let weak = glib::WeakRef::new();
        weak.set(Some(image));
        targets.push((key, weak));
    }

    /// Apply a newly decoded texture to every currently bound cell showing
    /// `path` at `key`. Returns whether any widget was updated.
    fn apply_ready(&self, path: &Path, key: ThumbKey, texture: &gdk::MemoryTexture) -> bool {
        let mut candidates: Vec<gtk::Image> = Vec::new();
        {
            let inner = self.inner.borrow();
            if let Some(targets) = inner.targets.get(path) {
                for (target_key, weak) in targets {
                    if *target_key != key {
                        continue;
                    }
                    if let Some(image) = weak.upgrade() {
                        let ptr = image.as_ptr() as usize;
                        if matches!(
                            inner.bindings.get(&ptr),
                            Some((bound_path, bound_key))
                                if bound_path == path && *bound_key == key
                        ) {
                            candidates.push(image);
                        }
                    }
                }
            }
        }
        for image in &candidates {
            image.set_paintable(Some(texture));
        }
        !candidates.is_empty()
    }

    fn ready_texture(&self, path: &Path, key: ThumbKey) -> Option<gdk::MemoryTexture> {
        let inner = self.inner.borrow();
        match inner.cache.get(path) {
            Some(ThumbEntry {
                key: cached,
                state: ThumbState::Ready(texture),
            }) if *cached == key => Some(texture.clone()),
            _ => None,
        }
    }

    fn ensure(&self, path: &Path, key: ThumbKey, size: i32) {
        let mut spawn_job: Option<ThumbJob> = None;
        {
            let mut inner = self.inner.borrow_mut();
            if let Some(entry) = inner.cache.get(path)
                && entry.key == key
            {
                return;
            }
            if inner.cache.len() >= MAX_CACHED_THUMBS {
                inner.cache.clear();
                inner.queue.clear();
            }
            inner.cache.insert(
                path.to_path_buf(),
                ThumbEntry {
                    key,
                    state: ThumbState::Pending,
                },
            );
            let job = ThumbJob {
                path: path.to_path_buf(),
                key,
                size,
            };
            if inner.active < MAX_CONCURRENT_THUMBS {
                inner.active += 1;
                spawn_job = Some(job);
            } else {
                inner.queue.push_back(job);
            }
        }
        if let Some(job) = spawn_job {
            spawn_thumb_job(job, self.tx.clone());
        }
    }

    fn finish_job(&self) {
        let next_job = {
            let mut inner = self.inner.borrow_mut();
            inner.active = inner.active.saturating_sub(1);
            if inner.active < MAX_CONCURRENT_THUMBS {
                let job = inner.queue.pop_front();
                if job.is_some() {
                    inner.active += 1;
                }
                job
            } else {
                None
            }
        };
        if let Some(job) = next_job {
            spawn_thumb_job(job, self.tx.clone());
        }
    }
}

fn spawn_thumb_job(job: ThumbJob, tx: Sender<ThumbMsg>) {
    std::thread::spawn(move || {
        let result = thumbs::decode_thumbnail(&job.path, job.size);
        let _ = tx.send((job.path, job.key, result));
    });
}

fn file_from_info(info: &gio::FileInfo) -> Option<gio::File> {
    info.attribute_object("standard::file")
        .and_then(|obj| obj.downcast::<gio::File>().ok())
}

#[derive(Debug, Clone)]
struct HistoryEntry {
    uri: String,
    selected_uri: Option<String>,
    scroll: f64,
}

#[derive(Debug, Clone)]
struct PendingRestore {
    selected_uri: Option<String>,
    scroll: f64,
}

struct FilterState {
    query: String,
    show_hidden: bool,
}

struct BrowserState {
    location: gio::File,
    uri: String,
    filter: String,
    sort: SortSpec,
    view_mode: ViewMode,
    show_preview: bool,
    back: Vec<HistoryEntry>,
    forward: Vec<HistoryEntry>,
    pending_restore: Option<PendingRestore>,
    pending_saw_loading: bool,
    /// Error from an operation that never reached the directory list (e.g. a
    /// failed remote mount). Shown on the error page until cleared.
    manual_error: Option<String>,
}

type GitStatusMsg = (u64, Option<GitStatus>);

pub struct Browser {
    pub root: gtk::Overlay,
    pub stack: gtk::Stack,
    pub preview: Rc<PreviewPanel>,
    pub search: ContentSearch,
    pub flat: FlatPage,
    window: Rc<WindowState>,
    pane_index: usize,
    state: Rc<RefCell<BrowserState>>,
    filter_state: Rc<RefCell<FilterState>>,
    sort_state: Rc<RefCell<SortSpec>>,
    dir_list: gtk::DirectoryList,
    sort_model: gtk::SortListModel,
    custom_filter: gtk::CustomFilter,
    custom_sorter: gtk::CustomSorter,
    list_sel: gtk::MultiSelection,
    grid_sel: gtk::MultiSelection,
    view_stack: gtk::Stack,
    list_view: gtk::ListView,
    grid_view: gtk::GridView,
    scrolled_list: gtk::ScrolledWindow,
    scrolled_grid: gtk::ScrolledWindow,
    nomatch_page: libadwaita::StatusPage,
    error_page: libadwaita::StatusPage,
    page: RefCell<Option<libadwaita::TabPage>>,
    mirroring: Cell<bool>,
    error_buttons: RefCell<Option<(gtk::Button, gtk::Button, gtk::Button)>>,
    git_marks: Rc<RefCell<HashMap<String, GitMark>>>,
    git_meta: Rc<RefCell<Option<(String, usize)>>>,
    git_generation: Cell<u64>,
    git_pending: RefCell<Option<Receiver<GitStatusMsg>>>,
    git_polling: Cell<bool>,
    thumbs: ThumbService,
    thumb_rx: RefCell<Receiver<ThumbMsg>>,
}

fn make_filter_func(state: Rc<RefCell<FilterState>>) -> impl Fn(&glib::Object) -> bool + 'static {
    move |obj| {
        let Some(info) = obj.downcast_ref::<gio::FileInfo>() else {
            return false;
        };
        let st = state.borrow();
        if !st.show_hidden && info.boolean("standard::is-hidden") {
            return false;
        }
        matches_filter(&info.display_name(), &st.query)
    }
}

fn sort_entry(info: &gio::FileInfo) -> SortEntry {
    SortEntry {
        name: info.display_name().to_string(),
        is_dir: info.file_type() == gio::FileType::Directory,
        size: format::file_size(info),
        mtime: info.attribute_uint64("time::modified") as i64,
        content_type: info
            .content_type()
            .map(|c| c.to_string())
            .unwrap_or_default(),
    }
}

fn make_sort_func(
    state: Rc<RefCell<SortSpec>>,
) -> impl Fn(&glib::Object, &glib::Object) -> gtk::Ordering + 'static {
    move |a, b| {
        let (Some(ia), Some(ib)) = (
            a.downcast_ref::<gio::FileInfo>(),
            b.downcast_ref::<gio::FileInfo>(),
        ) else {
            return gtk::Ordering::Equal;
        };
        let ea = sort_entry(ia);
        let eb = sort_entry(ib);
        match cmp_entries(&ea, &eb, &state.borrow()) {
            std::cmp::Ordering::Less => gtk::Ordering::Smaller,
            std::cmp::Ordering::Equal => gtk::Ordering::Equal,
            std::cmp::Ordering::Greater => gtk::Ordering::Larger,
        }
    }
}

fn set_icon_from_info(image: &gtk::Image, info: &gio::FileInfo, pixel_size: i32) {
    image.set_paintable(None::<&gdk::Texture>);
    if let Some(icon) = info.icon() {
        image.set_from_gicon(&icon);
    } else {
        image.set_icon_name(Some(if info.file_type() == gio::FileType::Directory {
            "folder-symbolic"
        } else {
            "text-x-generic-symbolic"
        }));
    }
    image.set_pixel_size(pixel_size);
}

fn popover_for_row(row: &impl IsA<gtk::Widget>) -> gtk::PopoverMenu {
    let popover = gtk::PopoverMenu::from_model(Some(&crate::menus::pane_menu()));
    popover.set_parent(row);
    popover.set_has_arrow(false);
    popover
}

fn attach_context_gesture(
    row: &gtk::Box,
    popover: &gtk::PopoverMenu,
    pos_cell: Rc<Cell<u32>>,
    selection: gtk::MultiSelection,
) {
    let gesture = gtk::GestureClick::new();
    gesture.set_button(3);
    let popover = popover.clone();
    let row = row.clone();
    gesture.connect_pressed(move |_, _n_press, x, y| {
        let pos = pos_cell.get();
        if !selection.is_selected(pos) {
            selection.select_item(pos, true);
        }
        let rect = gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1);
        popover.set_pointing_to(Some(&rect));
        popover.popup();
    });
    row.add_controller(gesture);
}

fn list_row_parts(
    row: &gtk::Widget,
) -> (gtk::Image, gtk::Label, gtk::Label, gtk::Label, gtk::Label) {
    let icon = row
        .first_child()
        .and_then(|w| w.downcast::<gtk::Image>().ok())
        .expect("list row icon");
    let name = icon
        .next_sibling()
        .and_then(|w| w.downcast::<gtk::Label>().ok())
        .expect("list row name");
    let badge = name
        .next_sibling()
        .and_then(|w| w.downcast::<gtk::Label>().ok())
        .expect("list row badge");
    let size = badge
        .next_sibling()
        .and_then(|w| w.downcast::<gtk::Label>().ok())
        .expect("list row size");
    let date = size
        .next_sibling()
        .and_then(|w| w.downcast::<gtk::Label>().ok())
        .expect("list row date");
    (icon, name, badge, size, date)
}

fn apply_git_badge(badge: &gtk::Label, mark: Option<GitMark>) {
    badge.remove_css_class("git-modified");
    badge.remove_css_class("git-new");
    badge.remove_css_class("git-deleted");
    badge.remove_css_class("git-dirty");
    match mark {
        Some(mark) => {
            badge.set_text(mark.badge());
            badge.add_css_class(mark.css_class());
            badge.set_tooltip_text(Some(mark.describe()));
            badge.set_visible(true);
        }
        None => {
            badge.set_text("");
            badge.set_tooltip_text(None);
            badge.set_visible(false);
        }
    }
}

fn build_list_factory(
    selection: gtk::MultiSelection,
    git_marks: Rc<RefCell<HashMap<String, GitMark>>>,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let positions: Rc<RefCell<HashMap<usize, Rc<Cell<u32>>>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let positions_setup = positions.clone();
    factory.connect_setup(move |_factory, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("tandem-list-row");
        let icon = gtk::Image::new();
        let name = gtk::Label::new(None);
        name.set_xalign(0.0);
        name.set_hexpand(true);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let badge = gtk::Label::new(None);
        badge.add_css_class("caption");
        badge.add_css_class("git-badge");
        badge.set_width_chars(2);
        badge.set_visible(false);
        let size = gtk::Label::new(None);
        size.add_css_class("dim-label");
        size.set_xalign(1.0);
        size.set_size_request(84, -1);
        let date = gtk::Label::new(None);
        date.add_css_class("dim-label");
        date.set_xalign(0.0);
        date.set_size_request(128, -1);
        date.set_ellipsize(gtk::pango::EllipsizeMode::End);
        row.append(&icon);
        row.append(&name);
        row.append(&badge);
        row.append(&size);
        row.append(&date);
        let popover = popover_for_row(&row);
        let pos_cell = Rc::new(Cell::new(0u32));
        positions_setup
            .borrow_mut()
            .insert(list_item.as_ptr() as usize, pos_cell.clone());
        attach_context_gesture(&row, &popover, pos_cell, selection.clone());
        list_item.set_child(Some(&row));
    });
    let positions_bind = positions.clone();
    let git_marks_bind = git_marks.clone();
    factory.connect_bind(move |_factory, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(info) = list_item
            .item()
            .and_then(|o| o.downcast::<gio::FileInfo>().ok())
        else {
            return;
        };
        if let Some(cell) = positions_bind.borrow().get(&(list_item.as_ptr() as usize)) {
            cell.set(list_item.position());
        }
        let Some(row) = list_item.child() else { return };
        let (icon, name, badge, size, date) = list_row_parts(&row);
        set_icon_from_info(&icon, &info, 16);
        name.set_text(&info.display_name());
        let name_key = info.name().to_string_lossy().into_owned();
        let mark = git_marks_bind.borrow().get(&name_key).copied();
        apply_git_badge(&badge, mark);
        if info.file_type() == gio::FileType::Directory {
            size.set_text("");
        } else {
            size.set_text(&format::human_size(format::file_size(&info)));
        }
        let mtime = info.attribute_uint64("time::modified") as i64;
        date.set_text(&format::format_mtime(mtime));
    });
    let positions_teardown = positions;
    factory.connect_teardown(move |_factory, obj| {
        if let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() {
            positions_teardown
                .borrow_mut()
                .remove(&(list_item.as_ptr() as usize));
        }
    });
    factory
}

fn build_grid_factory(
    selection: gtk::MultiSelection,
    git_marks: Rc<RefCell<HashMap<String, GitMark>>>,
    thumbs: ThumbService,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let positions: Rc<RefCell<HashMap<usize, Rc<Cell<u32>>>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let positions_setup = positions.clone();
    factory.connect_setup(move |_factory, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let cell = gtk::Box::new(gtk::Orientation::Vertical, 6);
        cell.add_css_class("tandem-grid-cell");
        cell.set_size_request(104, -1);
        let icon = gtk::Image::new();
        icon.set_halign(gtk::Align::Center);
        let name = gtk::Label::new(None);
        name.set_xalign(0.5);
        name.set_justify(gtk::Justification::Center);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        name.set_max_width_chars(14);
        name.set_lines(1);
        let badge = gtk::Label::new(None);
        badge.add_css_class("caption");
        badge.add_css_class("git-badge");
        badge.set_halign(gtk::Align::Center);
        badge.set_visible(false);
        cell.append(&icon);
        cell.append(&name);
        cell.append(&badge);
        let popover = popover_for_row(&cell);
        let pos_cell = Rc::new(Cell::new(0u32));
        positions_setup
            .borrow_mut()
            .insert(list_item.as_ptr() as usize, pos_cell.clone());
        attach_context_gesture(&cell, &popover, pos_cell, selection.clone());
        list_item.set_child(Some(&cell));
    });
    let positions_bind = positions.clone();
    let git_marks_bind = git_marks.clone();
    let thumbs_bind = thumbs.clone();
    factory.connect_bind(move |_factory, obj| {
        let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let Some(info) = list_item
            .item()
            .and_then(|o| o.downcast::<gio::FileInfo>().ok())
        else {
            return;
        };
        if let Some(cell) = positions_bind.borrow().get(&(list_item.as_ptr() as usize)) {
            cell.set(list_item.position());
        }
        let Some(cell) = list_item.child() else {
            return;
        };
        let icon = cell
            .first_child()
            .and_then(|w| w.downcast::<gtk::Image>().ok())
            .expect("grid icon");
        let name = icon
            .next_sibling()
            .and_then(|w| w.downcast::<gtk::Label>().ok())
            .expect("grid name");
        let badge = name
            .next_sibling()
            .and_then(|w| w.downcast::<gtk::Label>().ok())
            .expect("grid badge");
        name.set_text(&info.display_name());
        let name_key = info.name().to_string_lossy().into_owned();
        let content_type = info
            .content_type()
            .map(|value| value.to_string())
            .unwrap_or_default();
        let thumb_target = if info.file_type() != gio::FileType::Directory
            && thumbs::is_thumbnail_candidate(&name_key, &content_type)
            && format::file_size(&info) <= thumbs::MAX_THUMB_FILE_BYTES
        {
            file_from_info(&info)
                .and_then(|file| file.path())
                .map(|path| {
                    let key = (
                        info.attribute_uint64("time::modified"),
                        format::file_size(&info),
                    );
                    (path, key)
                })
        } else {
            None
        };
        if let Some((path, key)) = &thumb_target
            && let Some(texture) = thumbs_bind.ready_texture(path, *key)
        {
            thumbs_bind.register_image(&icon, path, *key);
            icon.set_paintable(Some(&texture));
        } else {
            set_icon_from_info(&icon, &info, GRID_THUMB_SIZE);
            if let Some((path, key)) = &thumb_target {
                thumbs_bind.register_image(&icon, path, *key);
                thumbs_bind.ensure(path, *key, GRID_THUMB_SIZE);
            } else {
                thumbs_bind.clear_binding(&icon);
            }
        }
        let mark = git_marks_bind.borrow().get(&name_key).copied();
        apply_git_badge(&badge, mark);
    });
    let positions_teardown = positions;
    factory.connect_teardown(move |_factory, obj| {
        if let Some(list_item) = obj.downcast_ref::<gtk::ListItem>() {
            positions_teardown
                .borrow_mut()
                .remove(&(list_item.as_ptr() as usize));
        }
    });
    factory
}

fn centered(child: &impl IsA<gtk::Widget>, spinner: bool) -> gtk::Box {
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.set_hexpand(true);
    outer.set_vexpand(true);
    outer.set_halign(gtk::Align::Center);
    outer.set_valign(gtk::Align::Center);
    let inner = gtk::Box::new(gtk::Orientation::Vertical, 10);
    if spinner {
        let sp = gtk::Spinner::new();
        sp.set_size_request(28, 28);
        sp.start();
        inner.append(&sp);
    }
    inner.append(child);
    outer.append(&inner);
    outer
}

impl Browser {
    pub fn new(window: Rc<WindowState>, pane_index: usize, session: &TabSession) -> Rc<Self> {
        let location = gio::File::for_uri(&session.location);
        let uri = location.uri().to_string();
        let show_hidden = window.settings.borrow().show_hidden;

        let state = Rc::new(RefCell::new(BrowserState {
            location: location.clone(),
            uri,
            filter: String::new(),
            sort: session.sort.clone(),
            view_mode: session.view_mode,
            show_preview: false,
            back: Vec::new(),
            forward: Vec::new(),
            pending_restore: None,
            pending_saw_loading: false,
            manual_error: None,
        }));
        let filter_state = Rc::new(RefCell::new(FilterState {
            query: String::new(),
            show_hidden,
        }));
        let sort_state = Rc::new(RefCell::new(session.sort.clone()));

        let dir_list = gtk::DirectoryList::new(Some(ATTRS), None::<&gio::File>);
        dir_list.set_monitored(true);
        let custom_filter = gtk::CustomFilter::new(make_filter_func(filter_state.clone()));
        let filter_model =
            gtk::FilterListModel::new(Some(dir_list.clone()), Some(custom_filter.clone()));
        let custom_sorter = gtk::CustomSorter::new(make_sort_func(sort_state.clone()));
        let sort_model =
            gtk::SortListModel::new(Some(filter_model.clone()), Some(custom_sorter.clone()));
        let list_sel = gtk::MultiSelection::new(Some(sort_model.clone()));
        let grid_sel = gtk::MultiSelection::new(Some(sort_model.clone()));

        let git_marks: Rc<RefCell<HashMap<String, GitMark>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let (thumb_tx, thumb_rx) = mpsc::channel::<ThumbMsg>();
        let thumbs = ThumbService::new(thumb_tx);
        let list_factory = build_list_factory(list_sel.clone(), git_marks.clone());
        let grid_factory = build_grid_factory(grid_sel.clone(), git_marks.clone(), thumbs.clone());
        let list_view = gtk::ListView::new(Some(list_sel.clone()), Some(list_factory));
        list_view.set_show_separators(false);
        list_view.add_css_class("file-view");
        list_view.add_css_class("tandem-list-view");
        let grid_view = gtk::GridView::new(Some(grid_sel.clone()), Some(grid_factory));
        grid_view.add_css_class("file-view");
        grid_view.add_css_class("tandem-grid-view");
        grid_view.set_min_columns(1);

        let scrolled_list = gtk::ScrolledWindow::new();
        scrolled_list.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scrolled_list.set_hexpand(true);
        scrolled_list.set_vexpand(true);
        scrolled_list.add_css_class("file-view");
        scrolled_list.set_child(Some(&list_view));
        let scrolled_grid = gtk::ScrolledWindow::new();
        scrolled_grid.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        scrolled_grid.set_hexpand(true);
        scrolled_grid.set_vexpand(true);
        scrolled_grid.add_css_class("file-view");
        scrolled_grid.set_child(Some(&grid_view));

        let view_stack = gtk::Stack::new();
        view_stack.set_hexpand(true);
        view_stack.set_vexpand(true);
        view_stack.add_named(&scrolled_list, Some("list"));
        view_stack.add_named(&scrolled_grid, Some("grid"));
        view_stack.set_visible_child_name(session.view_mode.as_str());

        // Status pages.
        let empty_page = libadwaita::StatusPage::new();
        empty_page.set_icon_name(Some("folder-open-symbolic"));
        empty_page.set_title("Folder Is Empty");
        empty_page.set_description(Some("This folder contains no files."));

        let nomatch_page = libadwaita::StatusPage::new();
        nomatch_page.set_icon_name(Some("system-search-symbolic"));
        nomatch_page.set_title("No Results Found");
        nomatch_page.set_description(Some("No items match the current filter."));

        let error_page = libadwaita::StatusPage::new();
        error_page.set_icon_name(Some("dialog-warning-symbolic"));
        error_page.set_title("Location Not Available");
        error_page.set_description(Some("This location can't be opened."));

        let stack = gtk::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        stack.add_css_class("file-view");
        stack.add_css_class("tandem-browser-stack");
        stack.set_focusable(true);

        let loading_label = gtk::Label::new(Some("Loading…"));
        loading_label.add_css_class("dim-label");
        let search = ContentSearch::new();
        let flat = FlatPage::new();
        stack.add_named(&centered(&loading_label, true), Some("loading"));
        stack.add_named(&empty_page, Some("empty"));
        stack.add_named(&nomatch_page, Some("nomatch"));
        stack.add_named(&error_page, Some("error"));
        stack.add_named(&view_stack, Some("view"));
        stack.add_named(search.root(), Some("search"));
        stack.add_named(flat.root(), Some("flat"));

        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.add_css_class("browser-frame");
        frame.set_hexpand(true);
        frame.set_vexpand(true);
        frame.append(&stack);

        let preview = PreviewPanel::new(window.clone());

        let root = gtk::Overlay::new();
        root.set_child(Some(&frame));
        root.add_overlay(&preview.root);
        root.set_hexpand(true);
        root.set_vexpand(true);
        preview.root.set_halign(gtk::Align::End);
        preview.root.set_valign(gtk::Align::Fill);
        preview.root.set_hexpand(false);
        preview.root.set_vexpand(true);
        preview.root.set_margin_top(8);
        preview.root.set_margin_bottom(8);
        preview.root.set_margin_end(8);
        preview.root.set_visible(false);

        let browser = Rc::new(Browser {
            root,
            stack,
            preview,
            search,
            flat,
            window,
            pane_index,
            state,
            filter_state,
            sort_state,
            dir_list,
            sort_model,
            custom_filter,
            custom_sorter,
            list_sel,
            grid_sel,
            view_stack,
            list_view,
            grid_view,
            scrolled_list,
            scrolled_grid,
            nomatch_page,
            error_page,
            page: RefCell::new(None),
            mirroring: Cell::new(false),
            error_buttons: RefCell::new(None),
            git_marks,
            git_meta: Rc::new(RefCell::new(None)),
            git_generation: Cell::new(0),
            git_pending: RefCell::new(None),
            git_polling: Cell::new(false),
            thumbs,
            thumb_rx: RefCell::new(thumb_rx),
        });
        browser.setup_error_buttons();
        browser.connect_signals();
        browser.setup_dnd();
        browser.start_thumb_polling();
        {
            let weak_exit = Rc::downgrade(&browser);
            let weak_open = Rc::downgrade(&browser);
            let weak_status = Rc::downgrade(&browser);
            browser.search.set_handlers(
                move || {
                    if let Some(b) = weak_exit.upgrade() {
                        b.exit_search();
                    }
                },
                move |m| {
                    if let Some(b) = weak_open.upgrade() {
                        b.open_search_match(m);
                    }
                },
            );
            browser.search.set_status_handler(move || {
                if let Some(b) = weak_status.upgrade() {
                    b.sync_toolbar_ui();
                }
            });
            let weak_exit = Rc::downgrade(&browser);
            let weak_open = Rc::downgrade(&browser);
            let weak_status = Rc::downgrade(&browser);
            browser.flat.set_handlers(
                move || {
                    if let Some(b) = weak_exit.upgrade() {
                        b.exit_flat_view();
                    }
                },
                move |entry| {
                    if let Some(b) = weak_open.upgrade() {
                        b.open_flat_entry(entry);
                    }
                },
            );
            browser.flat.set_status_handler(move || {
                if let Some(b) = weak_status.upgrade() {
                    b.sync_toolbar_ui();
                }
            });
        }
        browser.init();
        browser
    }

    fn setup_error_buttons(&self) {
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        buttons.set_halign(gtk::Align::Center);
        buttons.set_margin_top(6);
        let retry_btn = gtk::Button::with_label("Retry");
        retry_btn.add_css_class("pill");
        retry_btn.add_css_class("suggested-action");
        let home_btn = gtk::Button::with_label("Go Home");
        home_btn.add_css_class("pill");
        let close_btn = gtk::Button::with_label("Close Tab");
        close_btn.add_css_class("pill");
        buttons.append(&retry_btn);
        buttons.append(&home_btn);
        buttons.append(&close_btn);
        self.error_page.set_child(Some(&buttons));
        self.error_buttons
            .replace(Some((retry_btn, home_btn, close_btn)));
    }

    pub fn set_page(self: &Rc<Self>, page: libadwaita::TabPage) {
        self.page.replace(Some(page));
        self.refresh_state();
    }

    fn init(self: &Rc<Self>) {
        // Wire error page buttons.
        if let Some((retry_btn, home_btn, close_btn)) = self.error_buttons.borrow_mut().take() {
            let weak = Rc::downgrade(self);
            retry_btn.connect_clicked(move |_| {
                if let Some(browser) = weak.upgrade() {
                    browser.reload_or_remount();
                }
            });
            let weak = Rc::downgrade(self);
            home_btn.connect_clicked(move |_| {
                if let Some(browser) = weak.upgrade() {
                    let home = gio::File::for_path(glib::home_dir());
                    browser.navigate_file(home, true);
                }
            });
            let weak = Rc::downgrade(self);
            close_btn.connect_clicked(move |_| {
                if let Some(browser) = weak.upgrade() {
                    browser.window.activate("close-tab");
                }
            });
        }
        // Initial load.
        self.dir_list.set_file(Some(&self.location()));
        if self.dir_list.is_loading() {
            self.state.borrow_mut().pending_saw_loading = true;
        }
        self.refresh_state();
    }

    pub fn location(&self) -> gio::File {
        self.state.borrow().location.clone()
    }

    pub fn uri(&self) -> String {
        self.state.borrow().uri.clone()
    }

    pub fn display_name(&self) -> String {
        format::display_name_for_file(&self.location())
    }

    pub fn is_local_dir(&self) -> bool {
        self.location().uri_scheme().as_deref() == Some("file") && self.location().path().is_some()
    }

    pub fn is_in_trash(&self) -> bool {
        self.location().uri_scheme().as_deref() == Some("trash")
    }

    pub fn local_path(&self) -> Option<PathBuf> {
        if self.location().uri_scheme().as_deref() == Some("file") {
            self.location().path()
        } else {
            None
        }
    }

    pub fn can_go_back(&self) -> bool {
        !self.state.borrow().back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.state.borrow().forward.is_empty()
    }

    pub fn can_go_up(&self) -> bool {
        if self.is_in_trash() {
            return false;
        }
        self.location().parent().is_some()
    }

    pub fn crumbs(&self) -> Vec<Crumb> {
        format::breadcrumbs_for_file(&self.location())
    }

    pub fn filter_text(&self) -> String {
        self.state.borrow().filter.clone()
    }

    pub fn view_mode(&self) -> ViewMode {
        self.state.borrow().view_mode
    }

    pub fn sort_spec(&self) -> SortSpec {
        self.state.borrow().sort.clone()
    }

    pub fn show_preview(&self) -> bool {
        self.state.borrow().show_preview
    }

    fn active_sel(&self) -> gtk::MultiSelection {
        match self.state.borrow().view_mode {
            ViewMode::List => self.list_sel.clone(),
            ViewMode::Grid => self.grid_sel.clone(),
        }
    }

    fn active_scroll(&self) -> gtk::ScrolledWindow {
        match self.state.borrow().view_mode {
            ViewMode::List => self.scrolled_list.clone(),
            ViewMode::Grid => self.scrolled_grid.clone(),
        }
    }

    pub fn selection_count(&self) -> usize {
        self.active_sel().selection().size() as usize
    }

    pub fn selected_infos(&self) -> Vec<gio::FileInfo> {
        let sel = self.active_sel();
        let bits = sel.selection();
        let mut out = Vec::new();
        for i in 0..bits.size() {
            let pos = bits.nth(i as u32);
            if let Some(info) = self
                .sort_model
                .item(pos)
                .and_then(|o| o.downcast::<gio::FileInfo>().ok())
            {
                out.push(info);
            }
        }
        out
    }

    pub fn selected_files(&self) -> Vec<gio::File> {
        self.selected_infos()
            .iter()
            .filter_map(|info| self.file_for_info(info))
            .collect()
    }

    pub fn file_for_info(&self, info: &gio::FileInfo) -> Option<gio::File> {
        if let Some(obj) = info.attribute_object("standard::file")
            && let Ok(file) = obj.downcast::<gio::File>()
        {
            return Some(file);
        }
        let name = info.name();
        if name.as_os_str().is_empty() {
            return None;
        }
        Some(self.location().resolve_relative_path(name))
    }

    /// Number of items currently visible in the view (after hidden/filter/sort).
    pub fn item_count(&self) -> u32 {
        self.sort_model.n_items()
    }

    /// Number of entries the directory list reports (including hidden ones).
    pub fn base_count(&self) -> u32 {
        self.dir_list.n_items()
    }

    pub fn is_loading(&self) -> bool {
        self.dir_list.is_loading()
    }

    pub fn error_text(&self) -> Option<String> {
        self.dir_list
            .error()
            .map(|err| err.message().to_string())
            .or_else(|| self.state.borrow().manual_error.clone())
    }

    /// Display names of the visible items in current sort order.
    pub fn item_names(&self) -> Vec<String> {
        (0..self.sort_model.n_items())
            .filter_map(|i| {
                self.sort_model
                    .item(i)
                    .and_then(|o| o.downcast::<gio::FileInfo>().ok())
                    .map(|info| info.display_name().to_string())
            })
            .collect()
    }

    pub fn status_text(&self) -> String {
        if let Some(text) = self.flat.status_text() {
            return text;
        }
        if let Some(text) = self.search.status_text() {
            return text;
        }
        let st = self.state.borrow();
        let loading = self.dir_list.is_loading();
        let shown = self.sort_model.n_items();
        let base = self.dir_list.n_items();
        let selected = self.selection_count();
        if loading && shown == 0 {
            return "Loading…".to_string();
        }
        let mut text = if !st.filter.trim().is_empty() {
            format!("{} of {} items match “{}”", shown, base, st.filter.trim())
        } else {
            format!("{} item{}", shown, if shown == 1 { "" } else { "s" })
        };
        if loading {
            text.push_str(" · Loading…");
        }
        if selected > 0 {
            text.push_str(&format!(" · {selected} selected"));
        }
        if let Some((branch, changed)) = self.git_meta.borrow().as_ref()
            && !branch.is_empty()
        {
            text.push_str(&format!(" · git:{branch}"));
            if *changed > 0 {
                text.push_str(&format!(" ({changed} changed)"));
            }
        }
        text
    }

    fn capture_history_entry(&self) -> HistoryEntry {
        let st = self.state.borrow();
        let selected_uri = self
            .selected_infos()
            .first()
            .and_then(|info| self.file_for_info(info))
            .map(|f| f.uri().to_string());
        let adj = self.active_scroll().vadjustment();
        let max = (adj.upper() - adj.page_size()).max(0.0);
        let scroll = if max > 0.0 {
            (adj.value() / max).clamp(0.0, 1.0)
        } else {
            0.0
        };
        HistoryEntry {
            uri: st.uri.clone(),
            selected_uri,
            scroll,
        }
    }

    pub fn navigate_uri(self: &Rc<Self>, uri: &str, record: bool) {
        let file = gio::File::for_uri(uri);
        self.navigate_file(file, record);
    }

    pub fn navigate_target(self: &Rc<Self>, target: LocationTarget, record: bool) {
        let file = match target {
            LocationTarget::Path(path) => gio::File::for_path(path),
            LocationTarget::Uri(uri) => gio::File::for_uri(&uri),
        };
        self.navigate_file(file, record);
    }

    fn needs_mount(file: &gio::File) -> bool {
        matches!(
            file.uri_scheme().as_deref(),
            Some("sftp" | "smb" | "dav" | "davs" | "ftp" | "afp" | "nfs")
        )
    }

    pub fn navigate_file(self: &Rc<Self>, target: gio::File, record: bool) {
        if Self::needs_mount(&target) {
            self.mount_and_navigate(target, record);
            return;
        }
        self.navigate_direct(target, record);
    }

    fn navigate_direct(self: &Rc<Self>, target: gio::File, record: bool) {
        let new_uri = target.uri().to_string();
        let current_uri = self.state.borrow().uri.clone();
        if new_uri == current_uri {
            self.apply_filter_value(String::new(), false);
            self.reload_or_remount();
            return;
        }
        if record {
            let entry = self.capture_history_entry();
            let mut st = self.state.borrow_mut();
            st.back.push(entry);
            st.forward.clear();
        }
        self.set_location(target, None);
    }

    /// Mount a remote GIO location (SFTP/SMB/WebDAV/FTP) with the GTK mount
    /// dialog when credentials are needed, then navigate on success.
    fn mount_and_navigate(self: &Rc<Self>, target: gio::File, record: bool) {
        if record {
            let entry = self.capture_history_entry();
            let mut st = self.state.borrow_mut();
            st.back.push(entry);
            st.forward.clear();
        }
        self.state.borrow_mut().manual_error = None;
        let browser = self.clone();
        let target2 = target.clone();
        let op = gtk::MountOperation::new(Some(&self.window.window));
        target.mount_enclosing_volume(
            gio::MountMountFlags::NONE,
            Some(&op),
            None::<&gio::Cancellable>,
            move |result| match result {
                Ok(()) => browser.set_location(target2, None),
                // Already-mounted locations are fine to enumerate directly;
                // this is the normal path for Retry after a dropped server.
                Err(err) if err.matches(gio::IOErrorEnum::AlreadyMounted) => {
                    browser.set_location(target2, None);
                }
                Err(err) => {
                    let message =
                        format!("Couldn't connect to {}: {}", target2.uri(), err.message());
                    browser.set_mount_error(target2, &message);
                }
            },
        );
    }

    fn set_mount_error(self: &Rc<Self>, target: gio::File, message: &str) {
        let uri = target.uri().to_string();
        {
            let mut st = self.state.borrow_mut();
            st.location = target;
            st.uri = uri;
            st.filter.clear();
            st.manual_error = Some(message.to_string());
            st.pending_restore = None;
        }
        self.search.deactivate();
        self.preview.show_items(&[]);
        self.dir_list.set_file(None::<&gio::File>);
        self.git_marks.borrow_mut().clear();
        self.git_meta.replace(None);
        self.git_generation.set(self.git_generation.get() + 1);
        self.git_pending.replace(None);
        self.refresh_state();
        self.sync_toolbar_ui();
        self.window.update_actions();
    }

    fn set_location(self: &Rc<Self>, target: gio::File, restore: Option<PendingRestore>) {
        if self.search.is_active() {
            self.search.deactivate();
        }
        {
            let mut st = self.state.borrow_mut();
            st.location = target.clone();
            st.uri = target.uri().to_string();
            st.filter.clear();
            st.pending_restore = restore;
            st.pending_saw_loading = false;
            st.manual_error = None;
        }
        self.filter_state.borrow_mut().query.clear();
        self.reapply_filter();
        self.mirroring.set(true);
        self.list_sel.unselect_all();
        self.grid_sel.unselect_all();
        self.mirroring.set(false);
        // GtkDirectoryList ignores set_file for the same location, so clear it
        // first when reloading (retry after a failed mount/enumeration).
        if self
            .dir_list
            .file()
            .map(|f| f.equal(&target))
            .unwrap_or(false)
        {
            self.dir_list.set_file(None::<&gio::File>);
        }
        self.dir_list.set_file(Some(&target));
        if self.dir_list.is_loading() {
            self.state.borrow_mut().pending_saw_loading = true;
        }
        self.thumbs.clear();
        self.preview.show_items(&[]);
        self.refresh_state();
        self.focus_view();
        self.start_git_status();
        self.window.on_browser_navigated(self, &target);
    }

    /// Reload the current folder; for remote schemes this also retries the
    /// mount, so a dropped connection can recover with Retry / Ctrl+R.
    pub fn reload_or_remount(self: &Rc<Self>) {
        if self.search.is_active() {
            self.search.deactivate();
        }
        let target = self.location();
        self.state.borrow_mut().manual_error = None;
        if Self::needs_mount(&target) {
            self.mount_and_navigate(target, false);
            return;
        }
        self.dir_list.set_file(None::<&gio::File>);
        self.dir_list.set_file(Some(&target));
        self.refresh_state();
        self.start_git_status();
    }

    pub fn go_back(self: &Rc<Self>) {
        let current = self.capture_history_entry();
        let entry = {
            let mut st = self.state.borrow_mut();
            let Some(entry) = st.back.pop() else {
                return;
            };
            st.forward.push(current);
            entry
        };
        self.restore_history(entry);
    }

    pub fn go_forward(self: &Rc<Self>) {
        let current = self.capture_history_entry();
        let entry = {
            let mut st = self.state.borrow_mut();
            let Some(entry) = st.forward.pop() else {
                return;
            };
            st.back.push(current);
            entry
        };
        self.restore_history(entry);
    }

    fn restore_history(self: &Rc<Self>, entry: HistoryEntry) {
        let target = gio::File::for_uri(&entry.uri);
        let restore = PendingRestore {
            selected_uri: entry.selected_uri,
            scroll: entry.scroll,
        };
        self.set_location(target, Some(restore));
    }

    pub fn go_up(self: &Rc<Self>) {
        if let Some(parent) = self.location().parent() {
            self.navigate_file(parent, true);
        }
    }

    pub fn focus_view(&self) {
        if self.flat.is_active() {
            self.flat.focus_entry();
            return;
        }
        if self.search.is_active() {
            self.search.focus_entry();
            return;
        }
        let visible = self.stack.visible_child_name();
        if visible.as_deref() == Some("view") {
            match self.state.borrow().view_mode {
                ViewMode::List => {
                    self.list_view.grab_focus();
                }
                ViewMode::Grid => {
                    self.grid_view.grab_focus();
                }
            }
        } else {
            self.stack.grab_focus();
        }
    }

    fn sync_preview(&self) {
        if !self.state.borrow().show_preview {
            return;
        }
        let items: Vec<(gio::FileInfo, gio::File)> = self
            .selected_infos()
            .into_iter()
            .filter_map(|info| self.file_for_info(&info).map(|f| (info, f)))
            .collect();
        self.preview.show_items(&items);
    }

    pub fn select_pos_for_test(&self, pos: u32) {
        self.select_single_pos(pos);
    }

    fn select_single_pos(&self, pos: u32) {
        self.mirroring.set(true);
        self.list_sel.select_item(pos, true);
        self.grid_sel.select_item(pos, true);
        self.mirroring.set(false);
        self.sync_preview();
        self.sync_toolbar_ui();
        self.window.update_actions();
    }

    fn scroll_to_pos(&self, pos: u32) {
        match self.state.borrow().view_mode {
            ViewMode::List => {
                self.list_view
                    .scroll_to(pos, gtk::ListScrollFlags::NONE, None);
            }
            ViewMode::Grid => {
                self.grid_view
                    .scroll_to(pos, gtk::ListScrollFlags::NONE, None);
            }
        }
    }

    fn first_selected_pos(&self) -> Option<u32> {
        let bits = self.active_sel().selection();
        if bits.is_empty() {
            None
        } else {
            Some(bits.nth(0))
        }
    }

    pub fn select_all(&self) {
        self.mirroring.set(true);
        self.list_sel.select_all();
        self.grid_sel.select_all();
        self.mirroring.set(false);
        self.sync_preview();
        self.sync_toolbar_ui();
        self.window.update_actions();
    }

    fn find_pos_by_uri(&self, target_uri: &str) -> Option<u32> {
        let n = self.sort_model.n_items();
        for pos in 0..n {
            let Some(info) = self
                .sort_model
                .item(pos)
                .and_then(|o| o.downcast::<gio::FileInfo>().ok())
            else {
                continue;
            };
            if let Some(file) = self.file_for_info(&info)
                && file.uri().as_str() == target_uri
            {
                return Some(pos);
            }
        }
        None
    }

    fn try_apply_pending_restore(&self) {
        let pending = self.state.borrow().pending_restore.clone();
        let Some(pending) = pending else { return };
        if self.dir_list.is_loading() {
            return;
        }
        let base_n = self.dir_list.n_items();
        if base_n == 0 && !self.state.borrow().pending_saw_loading {
            return;
        }
        if let Some(sel_uri) = &pending.selected_uri
            && let Some(pos) = self.find_pos_by_uri(sel_uri)
        {
            self.select_single_pos(pos);
            self.scroll_to_pos(pos);
            self.state.borrow_mut().pending_restore = None;
            return;
        }
        let adj = self.active_scroll().vadjustment();
        let max = (adj.upper() - adj.page_size()).max(0.0);
        if max > 0.0 {
            adj.set_value(pending.scroll * max);
        }
        self.state.borrow_mut().pending_restore = None;
    }

    pub fn activate_pos(self: &Rc<Self>, pos: u32) {
        let Some(info) = self
            .sort_model
            .item(pos)
            .and_then(|o| o.downcast::<gio::FileInfo>().ok())
        else {
            return;
        };
        let Some(file) = self.file_for_info(&info) else {
            return;
        };
        if info.file_type() == gio::FileType::Directory {
            self.navigate_file(file, true);
            return;
        }
        let content_type = info
            .content_type()
            .map(|c| c.to_string())
            .unwrap_or_default();
        let name = info.display_name().to_string();
        if crate::archive::is_archive_name(&name, &content_type) {
            self.open_archive(file);
            return;
        }
        let launcher = gtk::FileLauncher::new(Some(&file));
        let window = self.window.clone();
        let name = info.display_name().to_string();
        launcher.launch(
            Some(&self.window.window),
            None::<&gio::Cancellable>,
            move |result| {
                if let Err(err) = result {
                    window.toast(&format!("Couldn't open “{name}”: {}", err.message()));
                }
            },
        );
    }

    pub fn activate_selected(self: &Rc<Self>) {
        if self.stack.visible_child_name().as_deref() != Some("view") {
            return;
        }
        if let Some(pos) = self.first_selected_pos() {
            self.activate_pos(pos);
        } else if self.sort_model.n_items() > 0 {
            self.activate_pos(0);
        }
    }

    fn reapply_filter(&self) {
        self.custom_filter
            .set_filter_func(make_filter_func(self.filter_state.clone()));
    }

    fn apply_filter_value(self: &Rc<Self>, query: String, select_first: bool) {
        self.state.borrow_mut().filter = query.clone();
        self.filter_state.borrow_mut().query = query;
        self.reapply_filter();
        if select_first && !self.state.borrow().filter.is_empty() && self.sort_model.n_items() > 0 {
            self.select_single_pos(0);
            self.scroll_to_pos(0);
        } else {
            self.sync_preview();
        }
        self.refresh_state();
    }

    pub fn type_char(self: &Rc<Self>, c: char) {
        if c.is_control() {
            return;
        }
        let mut query = self.state.borrow().filter.clone();
        query.push(c);
        self.apply_filter_value(query, true);
    }

    pub fn filter_backspace(self: &Rc<Self>) {
        let mut query = self.state.borrow().filter.clone();
        if query.pop().is_some() {
            self.apply_filter_value(query, true);
        }
    }

    pub fn apply_filter_from_entry(self: &Rc<Self>, text: &str) {
        if self.state.borrow().filter == text {
            return;
        }
        self.apply_filter_value(text.to_string(), true);
    }

    pub fn clear_filter(self: &Rc<Self>, focus: bool) {
        if self.state.borrow().filter.is_empty() {
            if focus {
                self.focus_view();
            }
            return;
        }
        self.apply_filter_value(String::new(), false);
        if focus {
            self.focus_view();
        }
    }

    /// Esc in the file view: clear filter, else close preview, else close terminal.
    pub fn escape_from_view(self: &Rc<Self>) {
        if !self.state.borrow().filter.is_empty() {
            self.clear_filter(true);
        } else if self.state.borrow().show_preview {
            self.toggle_preview();
        } else {
            self.window.activate("toggle-terminal");
        }
    }

    pub fn toggle_preview(self: &Rc<Self>) {
        let show = !self.state.borrow().show_preview;
        self.set_preview_visible(show);
    }

    pub fn set_preview_visible(self: &Rc<Self>, show: bool) {
        self.state.borrow_mut().show_preview = show;
        self.preview.root.set_visible(show);
        if show {
            self.sync_preview();
        } else {
            self.preview.show_items(&[]);
        }
        self.sync_toolbar_ui();
        self.window.update_actions();
        self.focus_view();
    }

    pub fn set_view_mode(self: &Rc<Self>, mode: ViewMode) {
        if self.state.borrow().view_mode == mode {
            return;
        }
        self.state.borrow_mut().view_mode = mode;
        self.view_stack.set_visible_child_name(mode.as_str());
        if let Some(pos) = self.first_selected_pos() {
            self.scroll_to_pos(pos);
        }
        self.focus_view();
        self.refresh_state();
    }

    pub fn toggle_view_mode(self: &Rc<Self>) {
        let next = match self.state.borrow().view_mode {
            ViewMode::List => ViewMode::Grid,
            ViewMode::Grid => ViewMode::List,
        };
        self.set_view_mode(next);
    }

    pub fn set_sort_key(self: &Rc<Self>, key: SortKey) {
        {
            let mut st = self.state.borrow_mut();
            st.sort.key = key;
            *self.sort_state.borrow_mut() = st.sort.clone();
        }
        self.reapply_sort();
        self.refresh_state();
    }

    pub fn set_sort_ascending(self: &Rc<Self>, ascending: bool) {
        {
            let mut st = self.state.borrow_mut();
            st.sort.ascending = ascending;
            *self.sort_state.borrow_mut() = st.sort.clone();
        }
        self.reapply_sort();
        self.refresh_state();
    }

    pub fn set_folders_first(self: &Rc<Self>, folders_first: bool) {
        {
            let mut st = self.state.borrow_mut();
            st.sort.folders_first = folders_first;
            *self.sort_state.borrow_mut() = st.sort.clone();
        }
        self.reapply_sort();
        self.refresh_state();
    }

    fn reapply_sort(&self) {
        self.custom_sorter
            .set_sort_func(make_sort_func(self.sort_state.clone()));
    }

    pub fn refresh_hidden(&self) {
        self.filter_state.borrow_mut().show_hidden = self.window.settings.borrow().show_hidden;
        self.reapply_filter();
        if self.search.is_active() {
            self.search.rerun();
        }
        if self.flat.is_active() {
            self.flat.rerun();
        }
        self.refresh_state();
    }

    pub fn reveal_path(self: &Rc<Self>, path: &Path) {
        let uri = gio::File::for_path(path).uri().to_string();
        self.reveal_uri_from(path.to_path_buf(), uri, 25);
    }

    /// Reload the current listing and select `path` once it appears.
    ///
    /// Own file operations rewrite entries via temp files and renames, which
    /// GtkDirectoryList's monitor does not reflect reliably; reload explicitly
    /// instead of waiting for inotify.
    pub fn reload_and_reveal(self: &Rc<Self>, path: &Path) {
        self.reload_or_remount();
        if self.flat.is_active() {
            self.flat.rerun();
        }
        self.reveal_path(path);
    }

    fn reveal_uri_from(self: &Rc<Self>, _path: PathBuf, uri: String, attempts_left: u32) {
        if let Some(pos) = self.find_pos_by_uri(&uri) {
            self.select_single_pos(pos);
            self.scroll_to_pos(pos);
            self.focus_view();
            return;
        }
        if attempts_left > 0 {
            let browser = self.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(80), move || {
                browser.reveal_uri_from(PathBuf::new(), uri, attempts_left - 1);
            });
        }
    }

    fn sync_toolbar_ui(&self) {
        if self.window.panes.get().is_some() {
            self.window.pane(self.pane_index).sync_toolbar();
        }
    }

    fn refresh_state(&self) {
        let loading = self.dir_list.is_loading();
        let err = self.dir_list.error();
        let base_n = self.dir_list.n_items();
        let shown_n = self.sort_model.n_items();
        let filter = self.state.borrow().filter.clone();
        let manual_error = self.state.borrow().manual_error.clone();
        let page_name = if self.flat.is_active() {
            "flat"
        } else if self.search.is_active() {
            "search"
        } else if let Some(message) = &manual_error {
            self.error_page.set_description(Some(message));
            "error"
        } else if let Some(err) = &err {
            self.error_page.set_description(Some(err.message()));
            "error"
        } else if loading && base_n == 0 && shown_n == 0 {
            "loading"
        } else if base_n == 0 {
            "empty"
        } else if shown_n == 0 {
            if filter.trim().is_empty() {
                self.nomatch_page.set_title("All Files Are Hidden");
                self.nomatch_page.set_description(Some(
                    "Hidden files are not shown. Press Ctrl+H to show them.",
                ));
            } else {
                self.nomatch_page.set_title("No Results Found");
                self.nomatch_page.set_description(Some(&format!(
                    "No items match “{}” in this folder.",
                    filter.trim()
                )));
            }
            "nomatch"
        } else {
            "view"
        };
        let was_visible = self.stack.visible_child_name();
        if was_visible.as_deref() != Some(page_name) {
            self.stack.set_visible_child_name(page_name);
        }
        if page_name == "view" && self.stack.has_focus() {
            self.focus_view();
        }
        if let Some(page) = self.page.borrow().as_ref() {
            page.set_title(&self.display_name());
            let icon_name = if self.is_in_trash() {
                "user-trash-symbolic"
            } else if self.location().uri_scheme().as_deref() == Some("file") {
                "folder-symbolic"
            } else {
                "folder-remote-symbolic"
            };
            let icon = gio::ThemedIcon::new(icon_name);
            page.set_icon(Some(&icon));
            page.set_loading(loading);
            let tooltip = match self.location().path() {
                Some(p) => format::shorten_home(&p),
                None => self.uri(),
            };
            page.set_tooltip(&tooltip);
        }
        self.try_apply_pending_restore();
        self.sync_toolbar_ui();
        self.window.update_actions();
    }

    pub fn flat_active(&self) -> bool {
        self.flat.is_active()
    }

    pub fn enter_flat_view(self: &Rc<Self>) {
        if !self.is_local_dir() {
            self.window.toast("Flat view works in local folders only");
            return;
        }
        if self.search.is_active() {
            self.search.deactivate();
        }
        let show_hidden = self.window.settings.borrow().show_hidden;
        self.flat.activate(self.local_path(), show_hidden);
        self.refresh_state();
        self.flat.focus_entry();
        self.sync_toolbar_ui();
        self.window.update_actions();
    }

    pub fn exit_flat_view(self: &Rc<Self>) {
        if !self.flat.is_active() {
            return;
        }
        self.flat.deactivate();
        self.refresh_state();
        self.focus_view();
        self.sync_toolbar_ui();
        self.window.update_actions();
    }

    pub fn set_flat_view(self: &Rc<Self>, on: bool) {
        if on {
            self.enter_flat_view();
        } else {
            self.exit_flat_view();
        }
    }

    fn open_flat_entry(self: &Rc<Self>, entry: &FlatEntry) {
        let file = gio::File::for_path(&entry.path);
        let launcher = gtk::FileLauncher::new(Some(&file));
        let window = self.window.clone();
        let name = entry
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| entry.relative.to_string_lossy().into_owned());
        launcher.launch(
            Some(&self.window.window),
            None::<&gio::Cancellable>,
            move |result| {
                if let Err(err) = result {
                    window.toast(&format!("Couldn't open “{name}”: {}", err.message()));
                }
            },
        );
    }

    /// Move the single selection by `delta` rows (clamped).
    pub fn move_selection(&self, delta: i32) {
        let n = self.sort_model.n_items();
        if n == 0 {
            return;
        }
        let current = self
            .first_selected_pos()
            .map(|p| p as i32)
            .unwrap_or(if delta >= 0 { -1 } else { n as i32 });
        let next = (current + delta).clamp(0, n as i32 - 1) as u32;
        self.select_single_pos(next);
        self.scroll_to_pos(next);
    }

    pub fn select_first(&self) {
        if self.sort_model.n_items() > 0 {
            self.select_single_pos(0);
            self.scroll_to_pos(0);
        }
    }

    pub fn select_last(&self) {
        let n = self.sort_model.n_items();
        if n > 0 {
            self.select_single_pos(n - 1);
            self.scroll_to_pos(n - 1);
        }
    }

    /// Git mark badge for an immediate child name (test hook).
    pub fn git_mark_for(&self, name: &str) -> Option<String> {
        self.git_marks
            .borrow()
            .get(name)
            .map(|mark| mark.badge().to_string())
    }

    pub fn git_branch(&self) -> Option<String> {
        self.git_meta
            .borrow()
            .as_ref()
            .map(|(branch, _)| branch.clone())
            .filter(|branch| !branch.is_empty())
    }

    fn start_thumb_polling(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(70), move || {
            let Some(browser) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            browser.poll_thumbs();
            glib::ControlFlow::Continue
        });
    }

    fn poll_thumbs(&self) {
        loop {
            let message = self.thumb_rx.borrow().try_recv();
            match message {
                Ok((path, key, result)) => {
                    self.thumbs.finish_job();
                    let texture = result.ok().map(|decoded| {
                        let bytes = glib::Bytes::from_owned(decoded.pixels);
                        gdk::MemoryTexture::new(
                            decoded.width,
                            decoded.height,
                            gdk::MemoryFormat::R8g8b8a8,
                            &bytes,
                            decoded.width as usize * 4,
                        )
                    });
                    let ready_texture = {
                        let mut inner = self.thumbs.inner.borrow_mut();
                        match inner.cache.get_mut(&path) {
                            Some(entry)
                                if entry.key == key
                                    && matches!(entry.state, ThumbState::Pending) =>
                            {
                                entry.state = match texture {
                                    Some(texture) => ThumbState::Ready(texture),
                                    None => ThumbState::Failed,
                                };
                                match &entry.state {
                                    ThumbState::Ready(texture) => Some(texture.clone()),
                                    _ => None,
                                }
                            }
                            _ => None,
                        }
                    };
                    if let Some(texture) = ready_texture {
                        self.thumbs.apply_ready(&path, key, &texture);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
    }

    fn start_git_status(self: &Rc<Self>) {
        let generation = self.git_generation.get() + 1;
        self.git_generation.set(generation);
        self.git_pending.replace(None);
        self.git_marks.borrow_mut().clear();
        self.git_meta.replace(None);
        let Some(path) = self.local_path() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.git_pending.replace(Some(rx));
        std::thread::spawn(move || {
            let status = gitstatus::status_for_dir(&path);
            let _ = tx.send((generation, status));
        });
        self.start_git_polling();
    }

    fn start_git_polling(self: &Rc<Self>) {
        if self.git_polling.get() {
            return;
        }
        self.git_polling.set(true);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(30), move || {
            let Some(browser) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let outcome = match browser
                .git_pending
                .borrow()
                .as_ref()
                .map(|rx| rx.try_recv())
            {
                None => (None, false),
                Some(Ok((generation, status))) => {
                    if generation == browser.git_generation.get() {
                        (Some(status), true)
                    } else {
                        (None, true)
                    }
                }
                Some(Err(TryRecvError::Empty)) => (None, true),
                Some(Err(TryRecvError::Disconnected)) => (None, false),
            };
            let (status, keep_going) = outcome;
            if let Some(status) = status {
                browser.git_pending.borrow_mut().take();
                browser.apply_git_status(status);
            }
            if keep_going && browser.git_pending.borrow().is_some() {
                glib::ControlFlow::Continue
            } else {
                browser.git_polling.set(false);
                glib::ControlFlow::Break
            }
        });
    }

    fn apply_git_status(self: &Rc<Self>, status: Option<GitStatus>) {
        if let Some(status) = status {
            let changed = status.marks.len();
            *self.git_marks.borrow_mut() = status.marks;
            self.git_meta.replace(Some((status.branch, changed)));
        } else {
            self.git_marks.borrow_mut().clear();
            self.git_meta.replace(None);
        }
        self.custom_sorter.changed(gtk::SorterChange::Different);
        self.sync_toolbar_ui();
        self.window.update_actions();
    }

    pub fn search_active(&self) -> bool {
        self.search.is_active()
    }

    pub fn enter_content_search(self: &Rc<Self>) {
        if !self.is_local_dir() {
            self.window
                .toast("Content search works in local folders only");
            return;
        }
        let show_hidden = self.window.settings.borrow().show_hidden;
        self.search.activate(self.local_path(), show_hidden);
        self.refresh_state();
        self.search.focus_entry();
        self.sync_toolbar_ui();
        self.window.update_actions();
    }

    pub fn exit_search(self: &Rc<Self>) {
        if !self.search.is_active() {
            return;
        }
        self.search.deactivate();
        self.refresh_state();
        self.focus_view();
        self.sync_toolbar_ui();
        self.window.update_actions();
    }

    pub fn open_search_match(self: &Rc<Self>, found: &SearchMatch) {
        let file = gio::File::for_path(&found.path);
        let launcher = gtk::FileLauncher::new(Some(&file));
        let window = self.window.clone();
        let name = found
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| found.path.display().to_string());
        launcher.launch(
            Some(&self.window.window),
            None::<&gio::Cancellable>,
            move |result| {
                if let Err(err) = result {
                    window.toast(&format!("Couldn't open “{name}”: {}", err.message()));
                }
            },
        );
    }

    /// Mount `file` as an archive through GVFS and navigate into it.
    pub fn open_archive(self: &Rc<Self>, file: gio::File) {
        let display_name = file
            .basename()
            .map(|b| b.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.uri().to_string());
        let spec = crate::archive::archive_mount_uri(&file);
        let spec_file = gio::File::for_uri(&spec);
        let browser = self.clone();
        let window = self.window.clone();
        spec_file.mount_enclosing_volume(
            gio::MountMountFlags::NONE,
            None::<&gtk::MountOperation>,
            None::<&gio::Cancellable>,
            move |result| match result {
                Ok(()) => {
                    let monitor = gio::VolumeMonitor::get();
                    let mut found = None;
                    for mount in monitor.mounts() {
                        let location = mount.default_location();
                        let uri = location.uri().to_string();
                        let decoded = crate::archive::percent_decode(&uri);
                        if decoded.trim_end_matches('/') == spec.trim_end_matches('/')
                            || uri.trim_end_matches('/') == spec.trim_end_matches('/')
                        {
                            found = Some(location);
                            break;
                        }
                    }
                    match found {
                        Some(location) => browser.navigate_direct(location, true),
                        None => window.error_dialog(
                            "Couldn't Open Archive",
                            &format!(
                                "“{display_name}” was mounted but its location could not be found."
                            ),
                        ),
                    }
                }
                Err(err) => window.error_dialog(
                    "Couldn't Open Archive",
                    &format!("“{display_name}”: {}", err.message()),
                ),
            },
        );
    }

    fn setup_dnd(self: &Rc<Self>) {
        // Outbound: drag the selected files as a GdkFileList. A controller can
        // only belong to one widget, so each view gets its own drag source.
        for attach in [
            |browser: &Rc<Self>, drag: gtk::DragSource| {
                browser.list_view.add_controller(drag);
            },
            |browser: &Rc<Self>, drag: gtk::DragSource| {
                browser.grid_view.add_controller(drag);
            },
        ] {
            let drag = gtk::DragSource::new();
            drag.set_actions(gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE);
            let weak = Rc::downgrade(self);
            drag.connect_prepare(move |_, _, _| {
                let b = weak.upgrade()?;
                let files = b.selected_files();
                if files.is_empty() {
                    return None;
                }
                let list = gtk::gdk::FileList::from_array(&files);
                let value = list.to_value();
                Some(gtk::gdk::ContentProvider::for_value(&value))
            });
            attach(self, drag);
        }

        // Inbound: drop local files into the current folder (copy).
        let target = gtk::DropTarget::new(
            gtk::gdk::FileList::static_type(),
            gtk::gdk::DragAction::COPY | gtk::gdk::DragAction::MOVE,
        );
        {
            let weak = Rc::downgrade(self);
            target.connect_drop(move |_, value, _, _| {
                let Some(b) = weak.upgrade() else {
                    return false;
                };
                b.handle_drop(value)
            });
        }
        self.root.add_controller(target);
    }

    fn handle_drop(self: &Rc<Self>, value: &glib::Value) -> bool {
        let Ok(list) = value.get::<gtk::gdk::FileList>() else {
            return false;
        };
        let mut paths: Vec<PathBuf> = Vec::new();
        for file in list.files() {
            match file.path() {
                Some(path) => paths.push(path),
                None => {
                    self.window.toast("Only local files can be dropped here");
                    return false;
                }
            }
        }
        let Some(dest) = self.local_path() else {
            self.window
                .toast("Files can only be dropped into local folders");
            return false;
        };
        let paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| p.parent() != Some(dest.as_path()))
            .collect();
        if paths.is_empty() {
            return false;
        }
        let dest_label = self.display_name();
        self.window.transfer().start_copy(paths, dest, dest_label);
        true
    }

    fn connect_signals(self: &Rc<Self>) {
        // Model state → refresh.
        {
            let weak = Rc::downgrade(self);
            self.dir_list.connect_loading_notify(move |dl| {
                if let Some(b) = weak.upgrade() {
                    if dl.is_loading() {
                        b.state.borrow_mut().pending_saw_loading = true;
                    }
                    b.refresh_state();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.dir_list.connect_error_notify(move |_| {
                if let Some(b) = weak.upgrade() {
                    b.refresh_state();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.dir_list.connect_items_changed(move |_, _, _, _| {
                if let Some(b) = weak.upgrade() {
                    b.refresh_state();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.sort_model.connect_items_changed(move |_, _, _, _| {
                if let Some(b) = weak.upgrade() {
                    b.refresh_state();
                }
            });
        }
        // Selection mirrored between list and grid views.
        {
            let weak = Rc::downgrade(self);
            self.list_sel.connect_selection_changed(move |sel, _, _| {
                if let Some(b) = weak.upgrade() {
                    b.on_selection_changed(sel, true);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.grid_sel.connect_selection_changed(move |sel, _, _| {
                if let Some(b) = weak.upgrade() {
                    b.on_selection_changed(sel, false);
                }
            });
        }
        // Activation (double click / Enter from the view itself).
        {
            let weak = Rc::downgrade(self);
            self.list_view.connect_activate(move |_, pos| {
                if let Some(b) = weak.upgrade() {
                    b.activate_pos(pos);
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.grid_view.connect_activate(move |_, pos| {
                if let Some(b) = weak.upgrade() {
                    b.activate_pos(pos);
                }
            });
        }
        // Clicking blank space in the views does not clear selection; clicking
        // the stack area focuses the current view for keyboard shortcuts.
        {
            let weak = Rc::downgrade(self);
            let click = gtk::GestureClick::new();
            click.set_propagation_phase(gtk::PropagationPhase::Capture);
            click.connect_pressed(move |_, _, _, _| {
                if let Some(b) = weak.upgrade()
                    && b.stack.visible_child_name().as_deref() != Some("view")
                {
                    b.stack.grab_focus();
                }
            });
            self.stack.add_controller(click);
        }
        // Right-clicking empty space in the file view offers New Folder / New
        // File for the current local folder. Clicks on rows/cells are ignored
        // here so the row context menu handles them.
        {
            let weak = Rc::downgrade(self);
            let gesture = gtk::GestureClick::new();
            gesture.set_button(3);
            gesture.connect_pressed(move |_, _, x, y| {
                let Some(b) = weak.upgrade() else {
                    return;
                };
                if !matches!(
                    b.stack.visible_child_name().as_deref(),
                    Some("view" | "empty" | "nomatch")
                ) || b.local_path().is_none()
                {
                    return;
                }
                let mut on_item = false;
                let stack_ptr = b.stack.as_ptr().cast::<std::ffi::c_void>();
                if let Some(mut widget) = b.stack.pick(x, y, gtk::PickFlags::DEFAULT) {
                    while widget.as_ptr().cast::<std::ffi::c_void>() != stack_ptr {
                        if widget.has_css_class("tandem-list-row")
                            || widget.has_css_class("tandem-grid-cell")
                        {
                            on_item = true;
                            break;
                        }
                        match widget.parent() {
                            Some(parent) => widget = parent,
                            None => break,
                        }
                    }
                }
                if on_item {
                    return;
                }
                b.window.set_active_pane(b.pane_index);
                let popover = gtk::PopoverMenu::from_model(Some(&crate::menus::background_menu()));
                popover.set_parent(&b.stack);
                popover.set_has_arrow(false);
                popover.connect_closed(|popover| popover.unparent());
                let rect = gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1);
                popover.set_pointing_to(Some(&rect));
                popover.popup();
            });
            self.stack.add_controller(gesture);
        }
    }

    fn on_selection_changed(&self, sel: &gtk::MultiSelection, from_list: bool) {
        if self.mirroring.get() {
            return;
        }
        let bits = sel.selection();
        self.mirroring.set(true);
        let other = if from_list {
            self.grid_sel.clone()
        } else {
            self.list_sel.clone()
        };
        other.unselect_all();
        if !bits.is_empty() {
            let all = gtk::Bitset::new_range(0, other.n_items());
            other.set_selection(&bits, &all);
        }
        self.mirroring.set(false);
        self.sync_preview();
        self.sync_toolbar_ui();
        self.window.update_actions();
    }
}
