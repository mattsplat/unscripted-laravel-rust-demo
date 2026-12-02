use laravel::config::Section;

#[derive(Clone, Section)]
pub struct OutpostServer {
    /// Where the game server is (`wss://...`) when it's hosted apart from the app. Unset, pages
    /// use ws://<this host>:8082.
    #[env("OUTPOST_SERVER_URL")]
    pub url: Option<String>,
}
