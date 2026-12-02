use laravel::foundation::ApplicationBuilder;
use laravel::prelude::*;

use crate::routes;

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_providers(|providers| {
            // The socket: the editor and the encrypted chat push to other pages.
            providers.add(unscripted_ui::Ui::new().socket());
        })
        .with_routing(|routing, _| {
            routing.web(routes::web::routes).health("/up");
        })
}
