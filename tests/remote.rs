//! Remote-folder acceptance test: browse a local WebDAV server through GVFS,
//! simulate the server going away (error state), bring it back and recover,
//! then navigate into a subfolder. Skips itself without a display.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use gio::prelude::*;
use gtk::glib;
use gtk4 as gtk;

use tandem::window::WindowState;

fn pump_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let ctx = glib::MainContext::default();
    let deadline = Instant::now() + timeout;
    loop {
        while ctx.pending() {
            ctx.iteration(false);
        }
        ctx.iteration(false);
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(v) = u8::from_str_radix(&input[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn respond(stream: &mut TcpStream, status: &str, headers: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn handle_connection(mut stream: TcpStream, root: &Path, available: bool) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut request = String::new();
    {
        let mut reader = BufReader::new(&mut stream);
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            if line == "\r\n" || line == "\n" {
                break;
            }
            request.push_str(&line);
            line.clear();
            if request.len() > 32_000 {
                break;
            }
        }
        // Drain a request body if Content-Length was sent (not needed for the
        // methods below, but keeps the connection tidy).
        if let Some(cl) = request.lines().find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().to_string())
        }) && let Ok(len) = cl.parse::<usize>()
        {
            let mut sink = vec![0u8; len.min(65_536)];
            let _ = reader.read_exact(&mut sink);
        }
    }
    if !available {
        respond(&mut stream, "503 Service Unavailable", "", b"");
        return;
    }
    let first = request.lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("/");
    let path_only = raw_path.split('?').next().unwrap_or("/");
    let rel = percent_decode(path_only.trim_start_matches('/'));
    let full = root.join(rel.trim_end_matches('/'));
    if !full.starts_with(root) {
        respond(&mut stream, "404 Not Found", "", b"");
        return;
    }
    match method {
        "OPTIONS" => respond(
            &mut stream,
            "200 OK",
            "DAV: 1\r\nAllow: OPTIONS, GET, HEAD, PROPFIND\r\n",
            b"",
        ),
        "GET" | "HEAD" => {
            if full.is_file() {
                let data = fs::read(&full).unwrap_or_default();
                if method == "GET" {
                    respond(&mut stream, "200 OK", "", &data);
                } else {
                    respond(&mut stream, "200 OK", "", b"");
                }
            } else {
                respond(&mut stream, "404 Not Found", "", b"");
            }
        }
        "PROPFIND" => {
            if !full.exists() {
                respond(&mut stream, "404 Not Found", "", b"");
                return;
            }
            let depth = request
                .lines()
                .find_map(|l| {
                    let lower = l.to_ascii_lowercase();
                    lower.strip_prefix("depth:").map(|v| v.trim().to_string())
                })
                .unwrap_or_else(|| "1".to_string());
            let mut entries: Vec<(PathBuf, String, bool)> = Vec::new();
            let display_rel = rel.trim_end_matches('/');
            entries.push((full.clone(), display_rel.to_string(), full.is_dir()));
            if full.is_dir() && depth != "0" {
                let mut names: Vec<String> = fs::read_dir(&full)
                    .map(|rd| {
                        rd.filter_map(|e| e.ok())
                            .map(|e| e.file_name().to_string_lossy().into_owned())
                            .collect()
                    })
                    .unwrap_or_default();
                names.sort();
                for name in names {
                    let p = full.join(&name);
                    let r = if display_rel.is_empty() {
                        name.clone()
                    } else {
                        format!("{display_rel}/{name}")
                    };
                    let is_dir = p.is_dir();
                    entries.push((p, r, is_dir));
                }
            }
            let mut xml = String::from(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<D:multistatus xmlns:D=\"DAV:\">",
            );
            for (p, r, is_dir) in entries {
                let mut href = format!(
                    "/{}",
                    r.split('/')
                        .map(|seg| { seg.replace('%', "%25").replace(' ', "%20") })
                        .collect::<Vec<_>>()
                        .join("/")
                );
                if href == "/" {
                    // keep root href as "/"
                } else if is_dir {
                    href.push('/');
                }
                xml.push_str("<D:response><D:href>");
                xml.push_str(&xml_escape(&href));
                xml.push_str("</D:href><D:propstat><D:prop>");
                if is_dir {
                    xml.push_str("<D:resourcetype><D:collection/></D:resourcetype>");
                } else {
                    let len = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                    xml.push_str("<D:resourcetype/>");
                    xml.push_str(&format!("<D:getcontentlength>{len}</D:getcontentlength>"));
                }
                xml.push_str(
                    "<D:getlastmodified>Mon, 01 Jan 2026 00:00:00 GMT</D:getlastmodified>",
                );
                xml.push_str(
                    "</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>",
                );
            }
            xml.push_str("</D:multistatus>");
            respond(
                &mut stream,
                "207 Multi-Status",
                "Content-Type: application/xml; charset=utf-8\r\n",
                xml.as_bytes(),
            );
        }
        _ => respond(&mut stream, "405 Method Not Allowed", "", b""),
    }
}

struct DavServer {
    port: u16,
    available: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl DavServer {
    fn start(root: PathBuf) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let available = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let available2 = available.clone();
        let stop2 = stop.clone();
        let handle = thread::spawn(move || {
            loop {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        handle_connection(stream, &root, available2.load(Ordering::SeqCst));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        DavServer {
            port,
            available,
            stop,
            handle: Some(handle),
        }
    }

    fn uri(&self) -> String {
        format!("dav://127.0.0.1:{}/", self.port)
    }
}

impl Drop for DavServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn webdav_disconnect_and_reconnect_with_ui() {
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!("skipping remote UI test: no DISPLAY or WAYLAND_DISPLAY");
        return;
    }
    if !Path::new("/usr/libexec/gvfsd-dav").exists() {
        eprintln!("skipping remote UI test: gvfsd-dav is not installed");
        return;
    }
    libadwaita::init().expect("libadwaita init");
    let tmp = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", tmp.path().join("config"));
    }

    let root = tmp.path().join("davroot");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("remote.txt"), b"hello dav").unwrap();
    fs::write(root.join("sub/nested.txt"), b"nested").unwrap();
    let server = DavServer::start(root);
    let uri = server.uri();

    let app = libadwaita::Application::builder()
        .application_id("dev.tandem.RemoteAcceptanceTest")
        .build();
    let _ = app.register(None::<&gio::Cancellable>);
    let ws = WindowState::new(&app);
    ws.navigate_active_uri(&uri);
    let browser = ws.active_browser().unwrap();
    assert!(
        pump_until(Duration::from_secs(20), || {
            browser.uri().starts_with("dav://")
                && !browser.is_loading()
                && browser.item_count() == 2
        }),
        "initial WebDAV browse failed: uri={} err={:?}",
        browser.uri(),
        browser.error_text()
    );
    let names = browser.item_names();
    assert!(names.contains(&"remote.txt".to_string()), "{names:?}");
    assert!(names.contains(&"sub".to_string()), "{names:?}");

    // Server goes away: reload / retry surfaces an error state.
    server.available.store(false, Ordering::SeqCst);
    browser.reload_or_remount();
    assert!(
        pump_until(Duration::from_secs(15), || browser.error_text().is_some()),
        "disconnect should surface an error (loading={}, err={:?})",
        browser.is_loading(),
        browser.error_text()
    );

    // Server returns: Retry / Ctrl+R recovers.
    server.available.store(true, Ordering::SeqCst);
    browser.reload_or_remount();
    assert!(
        pump_until(Duration::from_secs(20), || {
            !browser.is_loading() && browser.error_text().is_none() && browser.item_count() == 2
        }),
        "reconnect should recover: loading={} err={:?} count={}",
        browser.is_loading(),
        browser.error_text(),
        browser.item_count()
    );
    assert!(browser.item_names().contains(&"sub".to_string()));

    // Navigate into a subfolder over the reconnected mount.
    let sub_uri = format!("{uri}sub/");
    ws.navigate_active_uri(&sub_uri);
    assert!(
        pump_until(Duration::from_secs(15), || {
            browser.uri().trim_end_matches('/').ends_with("/sub")
                && !browser.is_loading()
                && browser.item_count() == 1
        }),
        "subfolder list failed: uri={} err={:?}",
        browser.uri(),
        browser.error_text()
    );
    assert_eq!(browser.item_names(), vec!["nested.txt".to_string()]);
}
