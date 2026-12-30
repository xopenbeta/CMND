#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod cards;
mod chart;
mod monitor;
mod settings;
mod telemetry;
mod updates;

pub(crate) const APP_ICON_PNG: &[u8] = include_bytes!("../../../packaging/AppIcon-1024.png");

use gpui::{prelude::*, px, size, App, Bounds, TitlebarOptions, WindowBounds, WindowOptions};
use gpui_platform::application;
use monitor::MonitorState;

// gpui swallows most errors via log_err; without a logger attached those
// vanish (e.g. the "compiled without font-kit, no text will be rendered" warn).
struct EprintlnLogger;

impl log::Log for EprintlnLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("[{}] {}", record.level(), record.args());
        }
    }
    fn flush(&self) {}
}

fn main() {
    log::set_boxed_logger(Box::new(EprintlnLogger)).ok();
    log::set_max_level(log::LevelFilter::Warn);
    application().run(|cx: &mut App| {
        #[cfg(target_os = "macos")]
        set_app_icon();
        let bounds = Bounds::centered(None, size(px(960.), px(660.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("CMND".into()),
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: None,
                }),
                window_min_size: Some(size(px(430.), px(350.))),
                ..Default::default()
            },
            |_, cx| cx.new(|cx| MonitorState::new(settings::Preferences::path(), cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
    });
}

/// Sets the Dock icon even when CMND is started as a bare Cargo binary.
/// Bundled releases also carry the same artwork as `AppIcon.icns`.
#[cfg(target_os = "macos")]
fn set_app_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(marker) = MainThreadMarker::new() else {
        return;
    };
    let data =
        unsafe { NSData::dataWithBytes_length(APP_ICON_PNG.as_ptr().cast(), APP_ICON_PNG.len()) };
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return;
    };
    let application = NSApplication::sharedApplication(marker);
    unsafe {
        application.setApplicationIconImage(Some(&image));
    }
}
