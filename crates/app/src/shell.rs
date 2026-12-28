//! The Windows interface: a frameless window filled by a web view, with the map drawn in a
//! child window over the hole the page leaves for it.

use serde_json::Value;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE};
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event_loop::ActiveEventLoop;
use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Icon, ResizeDirection, Window};
use wry::{WebContext, WebView, WebViewBuilder};

pub struct Shell {
    // The view must go before the window it's in.
    web: WebView,
    _context: WebContext,
    pub window: Window,
    messages: Receiver<Value>,
    shown: String,
}

fn page() -> String {
    include_str!("../ui/index.html")
        .replace("<link rel=\"stylesheet\" href=\"style.css\">", &format!("<style>{}</style>", include_str!("../ui/style.css")))
        .replace("<script src=\"app.js\"></script>", &format!("<script>{}</script>", include_str!("../ui/app.js")))
}

fn handle(w: &Window) -> Option<RawWindowHandle> {
    w.window_handle().ok().map(|h| h.as_raw())
}
fn hwnd(w: &Window) -> isize {
    match handle(w) {
        Some(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

impl Shell {
    /// Returns the shell and the child window to draw the map in.
    pub fn new(el: &ActiveEventLoop) -> Result<(Self, Window), String> {
        let icon = Icon::from_resource(1, None).ok();
        let a = Window::default_attributes()
            .with_title("Mapsmith")
            .with_inner_size(LogicalSize::new(1440, 860))
            .with_min_inner_size(LogicalSize::new(900, 560))
            .with_decorations(false)
            .with_undecorated_shadow(true)
            .with_window_icon(icon);
        let window = el.create_window(a).map_err(|e| e.to_string())?;
        let (tx, messages) = channel();
        let mut context = WebContext::new(crate::settings::folder().map(|f: PathBuf| f.join("webview")));
        let web = WebViewBuilder::with_web_context(&mut context)
            .with_html(page())
            .with_background_color((30, 30, 30, 255))
            .with_ipc_handler(move |r| {
                if let Ok(v) = serde_json::from_str(r.body()) {
                    let _ = tx.send(v);
                }
            })
            // Nothing in the page leads anywhere else.
            .with_navigation_handler(|u| u.starts_with("data:") || u.starts_with("about:") || u.is_empty())
            .build(&window)
            .map_err(|e| format!("Mapsmith needs Microsoft's WebView2, which this PC seems to be missing. Get it from https://developer.microsoft.com/microsoft-edge/webview2 and try again.\n\n({e})"))?;
        let b = Window::default_attributes().with_title("Mapsmith map").with_decorations(false).with_visible(false).with_inner_size(PhysicalSize::new(64, 64)).with_drag_and_drop(false);
        // Safe because the parent outlives it: both live in the app until it exits.
        let view = el.create_window(unsafe { b.with_parent_window(handle(&window)) }).map_err(|e| e.to_string())?;
        Ok((Shell { web, _context: context, window, messages, shown: String::new() }, view))
    }

    pub fn poll(&self) -> Option<Value> {
        self.messages.try_recv().ok()
    }

    /// Hand the page the current state, if it changed.
    pub fn show(&mut self, state: &Value) {
        let s = state.to_string();
        if s != self.shown {
            let _ = self.web.evaluate_script(&format!("window.ui&&ui({s})"));
            self.shown = s;
        }
    }
    /// The page has just loaded and knows nothing.
    pub fn forget(&mut self) {
        self.shown.clear();
    }

    /// Put the map where the page wants it. Zero size hides it.
    pub fn arrange(&self, view: &Window, m: &Value) {
        let n = |k: &str| m[k].as_f64().unwrap_or(0.0) * m["scale"].as_f64().unwrap_or(1.0);
        let (w, h) = (n("w").round() as u32, n("h").round() as u32);
        if w < 2 || h < 2 {
            return view.set_visible(false);
        }
        view.set_outer_position(PhysicalPosition::new(n("x").round() as i32, n("y").round() as i32));
        let _ = view.request_inner_size(PhysicalSize::new(w, h));
        view.set_visible(true);
        unsafe { SetWindowPos(hwnd(view) as _, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    }

    /// Send key presses to the map. Windows doesn't move focus to a child window by itself.
    pub fn focus(&self, view: &Window) {
        unsafe { SetFocus(hwnd(view) as _) };
    }

    pub fn resize(&self, edge: &str) {
        let d = match edge {
            "n" => ResizeDirection::North,
            "s" => ResizeDirection::South,
            "e" => ResizeDirection::East,
            "w" => ResizeDirection::West,
            "ne" => ResizeDirection::NorthEast,
            "nw" => ResizeDirection::NorthWest,
            "se" => ResizeDirection::SouthEast,
            _ => ResizeDirection::SouthWest,
        };
        let _ = self.window.drag_resize_window(d);
    }
}
