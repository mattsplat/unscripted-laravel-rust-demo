//! The demo's components. Compiled to wasm for the browser, where they run, and natively for the
//! server, which renders them on the first page load.

mod outpost;

pub use outpost::Outpost;

unscripted_ui::start!(Outpost);
