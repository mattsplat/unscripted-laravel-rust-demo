//! `/outpost`: the game, its HUD, and the map for both.

use std::sync::OnceLock;

use components::Outpost;
use laravel::config::Section;
use laravel::prelude::*;
use laravel::view::View;

use crate::config::outpost::OutpostServer;

/// `resources/outpost/map.json`, read on the first request and kept: it only changes with a
/// deploy, and the game server reads the same file.
static MAP: OnceLock<serde_json::Value> = OnceLock::new();

fn map() -> laravel::Result<&'static serde_json::Value> {
    if let Some(map) = MAP.get() {
        return Ok(map);
    }
    let path = laravel::config().app.resource_path("outpost/map.json");
    let map = serde_json::from_str(&std::fs::read_to_string(path)?)
        .map_err(|e| laravel::abort_with(500, format!("resources/outpost/map.json: {e}")))?;
    Ok(MAP.get_or_init(|| map))
}

pub async fn show(server: Section<OutpostServer>) -> laravel::Result<View> {
    let map = map()?.clone();
    let server = server.url.clone();
    Ok(view("outpost", data! { map, server })
        .with_html("hud", unscripted_ui::render(&Outpost::default())?))
}
