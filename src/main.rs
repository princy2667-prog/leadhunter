mod app;
mod application;
mod domain;
mod infrastructure;
mod interfaces;

use clap::Parser;
use interfaces::cli::{Cli, Command};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("leadhunter=info")),
        )
        .init();
    match Cli::parse().command {
        Command::Serve { port, host, common } => app::serve(common.into_settings(), &host, port).await,
        Command::CreateAdmin { username, display_name, data_dir } => app::create_admin(&data_dir, &username, display_name.as_deref()),
        Command::Crawl { niche, city, limit, common } => app::crawl_once(common.into_settings(), &niche, &city, limit).await,
    }
}
