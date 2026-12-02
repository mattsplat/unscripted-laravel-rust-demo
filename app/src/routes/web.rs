use components::{DataLab, Editor, ImageEditor, Markdown, SecretChat, Signup};
use laravel::prelude::*;

use crate::http::handlers::{docs, outpost};

pub fn routes(route: &mut Router) {
    route.view("/", "home");
    route.get("/outpost", outpost::show);
    route.get("/editor", unscripted_ui::page::<Editor>);
    route.get("/signup", unscripted_ui::page::<Signup>);
    route.get("/markdown", unscripted_ui::page::<Markdown>);
    route.get("/image", unscripted_ui::page::<ImageEditor>);
    route.get("/secret-chat", unscripted_ui::page::<SecretChat>);
    route.get("/data", unscripted_ui::page::<DataLab>);
    route.get("/docs", docs::index);
    route.get("/docs/{page}", docs::page);
}
