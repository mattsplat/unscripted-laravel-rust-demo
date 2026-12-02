//! The Unscripted demo on Laravel for Rust. Run it from this directory (see the README for the
//! game server and the builds): `cargo run`, then open http://127.0.0.1:8000/outpost.

use std::process::ExitCode;

mod docs;

use components::{DataLab, Editor, ImageEditor, Markdown, Outpost, SecretChat, Signup};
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
            // The socket: the editor and the encrypted chat push to other pages.
            providers.add(unscripted_ui::Ui::new().socket());
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.view("/", "home");
                route.get("/outpost", outpost);
                route.get("/editor", unscripted_ui::page::<Editor>);
                route.get("/signup", unscripted_ui::page::<Signup>);
                route.get("/markdown", unscripted_ui::page::<Markdown>);
                route.get("/image", unscripted_ui::page::<ImageEditor>);
                route.get("/secret-chat", unscripted_ui::page::<SecretChat>);
                route.get("/data", unscripted_ui::page::<DataLab>);
                route.get("/docs", docs::index);
                route.get("/docs/{page}", docs::page);
            });
        })
        .run()
}
