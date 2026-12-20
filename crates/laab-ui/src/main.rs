//! Native Windows entry point for LAAB (GPUI).

mod app;
mod components;
mod image_cache;
mod runtime;
mod theme;
mod util;
mod views;

use anyhow::Result;
use gpui::{
    AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use laab_core::service::LaabService;
use tracing_subscriber::EnvFilter;

use crate::app::{LaabApp, is_demo_mode};
use crate::runtime::TokioBridge;

const INITIAL_WIDTH: f32 = 1100.0;
const INITIAL_HEIGHT: f32 = 720.0;
const MIN_WIDTH: f32 = 760.0;
const MIN_HEIGHT: f32 = 480.0;

fn main() -> Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();

    let demo = is_demo_mode(std::env::args(), std::env::var("LAAB_DEMO").ok().as_deref());
    tracing::info!(demo, "starting LAAB Windows UI (GPUI)");

    let bridge = TokioBridge::new()?;
    let service = {
        let _guard = bridge.handle().enter();
        LaabService::new(demo)?
    };
    laab_core::notify::setup(laab_core::keychain::SERVICE);
    if !demo {
        laab_core::crash::install(&service.state.paths.root);
    }

    gpui_platform::application().run(move |cx| {
        app::init(cx);
        image_cache::init(service.clone(), bridge.clone(), cx);

        let bounds = Bounds::centered(None, size(px(INITIAL_WIDTH), px(INITIAL_HEIGHT)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(MIN_WIDTH), px(MIN_HEIGHT))),
            titlebar: Some(TitlebarOptions {
                title: Some("ลาบ — LINE สำหรับ Windows".into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        let service = service.clone();
        let bridge = bridge.clone();
        let open_task = cx.open_window(options, move |window, cx| {
            cx.new(|cx| LaabApp::new(service, bridge, demo, window, cx))
        });

        cx.spawn(async move |cx| {
            if let Err(err) = open_task.await {
                tracing::error!("failed to open main window: {err:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });

    Ok(())
}
