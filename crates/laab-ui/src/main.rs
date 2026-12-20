//! Native Windows entry point for LAAB (GPUI).

#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod app;
mod components;
mod image_cache;
mod liff_window;
mod runtime;
mod theme;
mod util;
mod views;
mod win_os;

use anyhow::Result;
use gpui::{AppContext, TitlebarOptions, WindowOptions, px, size};
use laab_core::service::LaabService;
use tracing_subscriber::EnvFilter;

use crate::app::{LaabApp, is_demo_mode};
use crate::runtime::TokioBridge;

const INITIAL_WIDTH: f32 = 1100.0;
const INITIAL_HEIGHT: f32 = 720.0;
const MIN_WIDTH: f32 = 760.0;
const MIN_HEIGHT: f32 = 480.0;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("mcp") {
        std::process::exit(laab_core::mcp_bridge::run(&args[2..]));
    }
    if args.get(1).map(String::as_str) == Some("liff-window") {
        std::process::exit(liff_window::run_subprocess());
    }
    laab_core::updater::cleanup_old_exe();

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();

    let demo = is_demo_mode(
        args.iter().cloned(),
        std::env::var("LAAB_DEMO").ok().as_deref(),
    );
    let initial_deep_link = win_os::extract_deep_link_arg(args.iter().cloned());

    // Prevent launching two instances; forward any `laab://` URI to the running one.
    let Some(_instance_guard) =
        win_os::acquire_single_instance(demo, initial_deep_link.as_deref())
    else {
        tracing::info!("another LAAB instance is already running; exiting");
        return Ok(());
    };

    if !demo
        && let Err(err) = win_os::register_deep_link_protocol()
    {
        tracing::warn!("failed to register laab:// protocol: {err:#}");
    }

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
    {
        let _guard = bridge.handle().enter();
        laab_core::mcp::start(&service.state);
    }

    let (saved_window, close_to_tray) = {
        let store = service.state.store();
        (
            win_os::load_window_state(&store),
            win_os::load_close_to_tray(&store),
        )
    };

    let shutdown_state = service.state.clone();
    gpui_platform::application()
        .with_assets(components::icons::EmbeddedAssets)
        .run(move |cx| {
        app::init(cx);
        image_cache::init(service.clone(), bridge.clone(), cx);
        liff_window::init(service.clone(), bridge.clone(), cx);

        let initial_bounds = win_os::initial_window_bounds(
            saved_window.as_ref(),
            INITIAL_WIDTH,
            INITIAL_HEIGHT,
            MIN_WIDTH,
            MIN_HEIGHT,
            cx,
        );
        let options = WindowOptions {
            window_bounds: Some(initial_bounds),
            window_min_size: Some(size(px(MIN_WIDTH), px(MIN_HEIGHT))),
            titlebar: Some(TitlebarOptions {
                title: Some("ลาบ — LINE สำหรับ Windows".into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        let service = service.clone();
        let bridge = bridge.clone();
        let initial_deep_link = initial_deep_link.clone();
        let open_task = cx.open_window(options, move |window, cx| {
            let main_hwnd = win_os::hwnd_from_window(window);
            let entity = cx.new(|cx| {
                LaabApp::new(
                    service,
                    bridge,
                    demo,
                    close_to_tray,
                    main_hwnd,
                    saved_window,
                    initial_deep_link,
                    window,
                    cx,
                )
            });

            // Intercept close (`×`) button to hide to System Tray when enabled.
            let weak_close = entity.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                weak_close
                    .update(cx, |app, cx| app.handle_window_should_close(window, cx))
                    .unwrap_or(true)
            });

            entity
        });

        cx.spawn(async move |cx| {
            if let Err(err) = open_task.await {
                tracing::error!("failed to open main window: {err:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });

    laab_core::mcp::shutdown(&shutdown_state);
    Ok(())
}
