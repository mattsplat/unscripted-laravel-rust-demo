//! The Unscripted demo on Laravel for Rust. Run it from this directory (see the README for the
//! game server and the builds): `cargo run`, then open http://127.0.0.1:8000/outpost.

use std::process::ExitCode;

use components::Outpost;
use laravel::prelude::*;
use laravel::view::View;

/// `/outpost`: the game, its HUD, and the map for both.
async fn outpost() -> laravel::Result<View> {
    let map: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(laravel::config().app.resource_path("outpost/map.json"))?)
        .map_err(|e| laravel::abort_with(500, format!("resources/outpost/map.json: {e}")))?;
    // Where the game server is: OUTPOST_SERVER_URL (wss://...) when it's hosted apart from the
    // app; unset, pages use ws://<this host>:8082.
    let server = std::env::var("OUTPOST_SERVER_URL").ok();
    Ok(view("outpost", data! { map, server }).with_html("hud", unscripted_ui::render(&Outpost::default())?))
}

fn main() -> ExitCode {
    Application::configure()
        .with_providers(|providers| {
            providers.add(unscripted_ui::Ui::new());
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.view("/", "home");
                route.get("/outpost", outpost);
            });
        })
        .run()
}
