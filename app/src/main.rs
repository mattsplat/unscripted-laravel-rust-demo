//! The Unscripted demo on Laravel for Rust. Run it from this directory (see the README for the
//! game server and the builds): `cargo run`, then open http://127.0.0.1:8000/outpost.

use std::process::ExitCode;

fn main() -> ExitCode {
    app::configure().run()
}
