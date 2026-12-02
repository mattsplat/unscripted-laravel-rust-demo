//! The demo's components. Compiled to wasm for the browser, where they run, and natively for the
//! server, which renders them on the first page load and runs their `#[server]` functions.

mod data_lab;
mod editor;
mod image_editor;
mod markdown;
mod outpost;
mod secret_chat;
mod signup;

pub use data_lab::DataLab;
pub use editor::Editor;
pub use image_editor::ImageEditor;
pub use markdown::Markdown;
pub use outpost::Outpost;
pub use secret_chat::SecretChat;
pub use signup::Signup;

unscripted_ui::start!(
    Outpost,
    Editor,
    Signup,
    Markdown,
    ImageEditor,
    SecretChat,
    DataLab
);
