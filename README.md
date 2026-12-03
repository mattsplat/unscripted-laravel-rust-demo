# Unscripted on Laravel for Rust

Demos of [unscripted-ui](https://github.com/mattsplat/unscripted-ui-rust): components written in
Rust that run in the browser as WebAssembly, on [Laravel for Rust](https://laravel.com/rust). The PHP
version is [unscripted-laravel-demo](https://github.com/mattsplat/unscripted-laravel-demo).

**[Read the docs](https://unscripted-rust.splat.codes/docs)**

## Installation

You need Rust 1.99 or later. You don't need a database.

```sh
git clone https://github.com/mattsplat/unscripted-laravel-rust-demo.git
cd unscripted-laravel-rust-demo/app

# key:generate makes app/.env with a new APP_KEY
cargo run -- key:generate
cargo run    # http://127.0.0.1:8000
```

The components' browser build, `app/public/app.wasm`, is in the repo, so you don't need to build it
yourself.

Outpost also needs its game server. Run it in another terminal from the repo's root:

```sh
cd outpost/server && cargo run --release -- ../../app/resources/outpost/map.json
```

It listens on port 8082. Set `OUTPOST_PORT` to change the port and `OUTPOST_BOTS` to change the
team size. If the game server runs somewhere else, set `OUTPOST_SERVER_URL=wss://...` in `app/.env`.

## The demos

| Page | What it shows |
| --- | --- |
| `/outpost` | A team shooter: Raiders against Guards, team deathmatch. |
| `/editor` | A collaborative editor built on the yrs CRDT. Edits made offline merge when you reconnect. |
| `/signup` | One `check()` function validates the form as you type, and again on the server, with the same messages. |
| `/markdown` | pulldown-cmark renders the live preview. When you publish, the server's render matches it byte for byte. |
| `/image` | Resize, crop, rotate and filter a photo in the browser, then upload only the small result. |
| `/secret-chat` | End-to-end encrypted chat. The keys stay in the browser, and the server relays only ciphertext. |
| `/data` | Search, sort and group 100,000 rows in the browser, or drop in a CSV that never leaves your machine. |
| `/docs` | unscripted-ui's documentation, from the version the app is built with ([online](https://unscripted-rust.splat.codes/docs)). |

## How it's put together

- `app/`: the Laravel for Rust app. It uses the same layout as a new Laravel for Rust app:
  - `src/app.rs` configures it.
  - `src/routes/web.rs` has the routes.
  - `src/http/handlers/` has the handlers.
  - `src/config/` has the config sections.
  - `tests/` has the page tests.
- `components/`: the components and their templates. They're compiled twice: to wasm for the
  browser, and natively for `app`, which renders their first view.
- `outpost/`: the game and its game server, copied from the PHP demo.
  - The game (`outpost/src`) is Rust drawn with WebGL 2. Its built files are in
    `app/public/wasm/outpost`.
  - The game server (`outpost/server`) runs the game 60 times a second and decides every move and
    hit.
  - `outpost/README.md` explains the netcode, the bots and the map. Its paths and `npm` commands
    are the PHP demo's.

Outpost's HUD (`components/src/outpost.rs`) runs in the browser. It hears the game's `outpost-*`
events, such as `outpost-hp` and `outpost-kill`, through `Unscripted.dispatch`, and makes no server
calls. It sends requests back to the game as `outpost:join` and `outpost:level` events.

## Development

Run every test from the repo's root:

```sh
cargo test --workspace
```

After you change `components/`, rebuild `app/public/app.wasm` and commit it with your change.
Otherwise the browser runs the old components against the new server. Run this from the repo's
root:

```sh
rustup target add wasm32-wasip1      # once
cargo build -p components --lib --release --target wasm32-wasip1 \
  && cp target/wasm32-wasip1/release/components.wasm app/public/app.wasm
```

The build is committed because Laravel Cloud's build has no `rustup`, so it can't add the wasm
target. To make the file smaller, run Binaryen's `wasm-opt` on it before you commit:

```sh
wasm-opt -Oz --enable-bulk-memory --enable-sign-ext --enable-nontrapping-float-to-int \
  app/public/app.wasm -o app/public/app.wasm
```

To rebuild the game, you need the `wasm32-unknown-unknown` target and wasm-bindgen-cli 0.2.130:

```sh
cd outpost && cargo build --target wasm32-unknown-unknown --release \
  && wasm-bindgen --target web --no-typescript --out-dir ../app/public/wasm/outpost \
     target/wasm32-unknown-unknown/release/outpost.wasm
```

`unscripted-ui` comes from GitHub. The root `Cargo.toml` pins it to a commit. To work against a
local copy instead, add this to the root `Cargo.toml`:

```toml
[patch."https://github.com/mattsplat/unscripted-ui-rust"]
unscripted-ui = { path = "../unscripted-ui-rust" }
```

Builds use Laravel for Rust's shared build cache in `~/.cargo/build/laravel-rust`. Running
`cargo clean` on its own empties that cache for every Laravel for Rust app on your machine. Use
`cargo clean --workspace` to clean only this project.

## License

The code is MIT licensed. The gun models are from Quaternius's Ultimate Gun Pack, which is CC0 (see
`outpost/models/LICENSE.txt`).
