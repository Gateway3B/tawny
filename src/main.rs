#[cfg(target_os = "android")]
mod android_plugin;

mod api;

mod app;

mod auth;

mod cache;

mod components;

mod data_change;

mod downloads;

#[cfg(feature = "server")]
mod db;

#[cfg(feature = "server")]
mod health;

#[cfg(feature = "hosted-host")]
mod host;

#[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
mod hosted_page;

mod library_move;

mod library_sync;

mod local_progress;
// The relay is Android's; the server build compiles it only to test it.
#[cfg(any(target_os = "android", all(test, feature = "server")))]
mod local_relay;

#[cfg(target_os = "android")]
mod local_streams;

#[cfg(any(feature = "server", target_os = "android"))]
mod sabr;

mod models;

mod playback_resolver;

#[cfg(feature = "server")]
mod server;

#[cfg(feature = "server")]
mod server_router;

mod device_backend;

mod server_url;

mod state;

mod subscriptions_io;

#[cfg(feature = "server")]
mod telemetry;

#[cfg(target_os = "android")]
mod video_export;

#[cfg(any(feature = "desktop", feature = "mobile"))]
mod updater;

mod youtube_links;

#[cfg(not(feature = "hosted-host"))]
use app::App;
// Both features re-export the same `dioxus-desktop` crate.
#[cfg(all(
    feature = "desktop",
    not(feature = "mobile"),
    not(feature = "hosted-host")
))]
use dioxus::desktop::Config as NativeConfig;

#[cfg(all(feature = "mobile", not(feature = "hosted-host")))]
use dioxus::mobile::Config as NativeConfig;

#[cfg(feature = "server")]
fn main() {
    let _ = dotenvy::dotenv();
    telemetry::init();
    dioxus::serve(|| async move {
        let state = server::AppServerState::initialize()
            .await
            .unwrap_or_else(|_| panic!("Tawny initialization failed; check configuration and private database migration status."));
        server::spawn_subscription_poller(state.clone());
        server_router::router(state).await
    });
}

#[cfg(not(feature = "server"))]
fn main() {
    g3_auth::init();
    g3_ui::init_auto_mode();
    // Before `launch`: the first render already calls server functions. The
    // cookie runtime is initialized above so the first request can restore its
    // session. See `server_url` for why the URL cannot come from the usual
    // persistence helper.
    server_url::install();

    // Before launch too, so Settings finds the updater ready.
    #[cfg(any(feature = "desktop", feature = "mobile"))]
    updater::configure();

    // Hosted mode, as every release builds: the web build in the WebView, with this process
    // as its host.
    #[cfg(feature = "hosted-host")]
    host::launch();

    // The native UI, for builds made without `--hosted`.
    #[cfg(not(feature = "hosted-host"))]
    launch_native();
}

#[cfg(not(any(feature = "server", feature = "hosted-host")))]
fn launch_native() {
    // Desktop Media reaches the player through the app's WebView, which its
    // Rust cannot find by itself; until it has a runner its calls answer
    // `Err`. Media is called from components and handlers, where `eval` finds
    // the page. A hosted build needs none: under a desktop host the page runs
    // Media itself, since it is the WebView.
    #[cfg(feature = "desktop")]
    g3_native_plugins::Media::new().set_page_runner(|script| {
        dioxus::document::eval(script);
        Ok(())
    });

    #[cfg(any(feature = "desktop", feature = "mobile"))]
    let config = NativeConfig::new().with_custom_head(app::native_head());

    // The window needs its own icon, including when run without dx's packager.
    // Embedding the ICO also makes Cargo relink when its Windows resource changes.
    #[cfg(all(feature = "desktop", not(feature = "mobile")))]
    let config = config
        .with_window(dioxus::desktop::WindowBuilder::new().with_title("Tawny"))
        .with_icon(
            dioxus::desktop::icon_from_memory(include_bytes!("../assets/icon/icon.ico"))
                .expect("the bundled Tawny icon is valid"),
        );

    #[cfg(all(feature = "desktop", not(feature = "mobile"), target_os = "windows"))]
    let config = config.with_menu(None);

    #[cfg(any(feature = "desktop", feature = "mobile"))]
    dioxus::LaunchBuilder::new().with_cfg(config).launch(App);

    #[cfg(not(any(feature = "desktop", feature = "mobile")))]
    dioxus::launch(App);
}
