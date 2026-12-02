# Unscripted on Laravel for Rust

The Unscripted demo, on [Laravel for Rust](https://github.com/laravel/rust-framework), with
components from [unscripted-ui](https://github.com/mattsplat/unscripted-ui-rust) that run in the
browser. The PHP version is [unscripted-laravel-demo](https://github.com/mattsplat/unscripted-laravel-demo).

## Outpost

A team shooter (Raiders against Guards, team deathmatch), ported from the PHP demo.

- `outpost/`: the game and its game server, copied from the PHP demo unchanged. The game is Rust
  drawn with WebGL 2 (`outpost/src`), built with wasm-bindgen into `app/public/wasm/outpost`. The
  game server (`outpost/server`, native Rust) runs the game 60 times a second and decides every
  move and hit. See `outpost/README.md` for how it plays over the network, the bots and the map.
- `components/src/outpost.rs` and `components/templates/outpost.html`: the HUD (joining, health,
  the kill feed, the scores, the bots' level), an unscripted-ui component. In the PHP demo it was a
  PHP component running in the browser; here it's Rust running in the browser.
- `app/resources/views/outpost.html`: the page, the HUD's static parts and the sounds.

The game talks to the page with `outpost-*` events (`outpost-hp`, `outpost-kill`, ...). The page
passes them to the HUD with `Unscripted.dispatch`, and the HUD's `#[on("outpost-hp")]` actions run
in the browser, at the game's pace, with no server call. What the HUD asks of the game (joining,
the bots' level) comes back as `outpost:join` and `outpost:level` events, which the page hands to
`window.outpost`.

## Running it

```sh
# Once: the components' wasm, which the HUD and the demos run in the browser
# (needs rustup target add wasm32-wasip1)
cargo build -p components --lib --release --target wasm32-wasip1 \
  && cp target/wasm32-wasip1/release/components.wasm app/public/app.wasm

# The game server, on port 8082 (OUTPOST_PORT to change it; OUTPOST_BOTS for the team size)
cd outpost/server && cargo run --release -- ../../app/resources/outpost/map.json

# The app, in another terminal
cd app && cp .env.example .env && sed -i '' "s|^APP_KEY=|APP_KEY=base64:$(openssl rand -base64 32)|" .env
cargo run    # http://127.0.0.1:8000/outpost
```

With the game server somewhere else, set `OUTPOST_SERVER_URL=wss://...` for the app (read by the
`OutpostServer` config section in `app/src/config/outpost.rs`). The app answers health checks at `/up`.

`cd app && cargo test` runs the page tests in `app/tests/` and the docs' unit tests.

## The app's layout

`app/` follows the layout of a new Laravel for Rust app: `src/main.rs` runs `configure` from
`src/app.rs`, routes are in `src/routes/web.rs`, handlers in `src/http/handlers/`, config sections in
`src/config/`, and `src/testing.rs` builds the app for `#[laravel::test]`. `.cargo/config.toml`
uses Laravel for Rust's shared build cache (`~/.cargo/build/laravel-rust`), so `cargo clean --workspace`
cleans only this project.

To rebuild the game itself (the built files are already in `app/public/wasm/outpost`), with the
wasm32-unknown-unknown target and wasm-bindgen-cli 0.2.130:

```sh
cd outpost && cargo build --target wasm32-unknown-unknown --release \
  && wasm-bindgen --target web --no-typescript --out-dir ../app/public/wasm/outpost target/wasm32-unknown-unknown/release/outpost.wasm
```

For production, shrink `app/public/app.wasm` with Binaryen's `wasm-opt`:
`wasm-opt -Oz --enable-bulk-memory --enable-sign-ext --enable-nontrapping-float-to-int app/public/app.wasm -o app/public/app.wasm`.

`unscripted-ui` isn't on crates.io yet, so it comes from GitHub, pinned to a commit in the root
`Cargo.toml` (`[workspace.dependencies]`). To try a local copy, add
`[patch."https://github.com/mattsplat/unscripted-ui-rust"] unscripted-ui = { path = "../unscripted-ui-rust" }`
to the root `Cargo.toml`.

## License

The code is MIT. The guns' models are Quaternius's Ultimate Gun Pack, CC0
(`outpost/models/LICENSE.txt`).
