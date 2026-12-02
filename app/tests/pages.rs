use laravel::testing::prelude::*;

#[laravel::test]
async fn the_health_check_answers(app: Application) {
    app.get("/up").await.assert_ok();
}

#[laravel::test]
async fn the_menu_lists_the_demos(app: Application) {
    app.get("/").await.assert_ok().assert_see("Outpost");
}

#[laravel::test]
async fn every_demo_page_renders(app: Application) {
    for path in [
        "/outpost",
        "/editor",
        "/signup",
        "/markdown",
        "/image",
        "/secret-chat",
        "/data",
    ] {
        app.get(path).await.assert_ok();
    }
}

fn app_with_a_hosted_game_server() -> Application {
    app::testing::configure()
        .with_env("OUTPOST_SERVER_URL", "wss://outpost.example.com")
        .create()
}

#[laravel::test(app = app_with_a_hosted_game_server)]
async fn outpost_uses_the_configured_game_server(app: Application) {
    app.get("/outpost")
        .await
        .assert_ok()
        .assert_see("wss://outpost.example.com");
}

#[laravel::test]
async fn the_docs_render_and_unknown_pages_are_not_found(app: Application) {
    app.get("/docs").await.assert_ok();
    app.get("/docs/quickstart").await.assert_ok();
    app.get("/docs/no-such-page").await.assert_not_found();
}
