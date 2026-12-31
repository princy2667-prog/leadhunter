use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::app::Settings;

#[derive(Parser)]
#[command(name = "leadhunter", version, about = "Find business leads on Google Maps, audit their websites and export Excel reports")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Start the lead dashboard (http://127.0.0.1:8080)
    Serve {
        #[arg(long, default_value_t = 8080)]
        port: u16,
        /// Address to listen on: 127.0.0.1 = this computer only, 0.0.0.0 = the whole network
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[command(flatten)]
        common: CommonArgs,
    },
    /// Create an Admin account (asks for the password)
    CreateAdmin {
        #[arg(long)]
        username: String,
        /// Name shown in the dashboard (defaults to the username)
        #[arg(long)]
        display_name: Option<String>,
        /// Folder for the leads database
        #[arg(long, default_value = "data")]
        data_dir: PathBuf,
    },
    /// Run one crawl from the terminal and write the Excel report
    Crawl {
        /// Business type, e.g. "dentist"
        #[arg(long)]
        niche: String,
        /// City, e.g. "Surat"
        #[arg(long)]
        city: String,
        /// Maximum businesses to collect (1-200)
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=200))]
        limit: u32,
        #[command(flatten)]
        common: CommonArgs,
    },
}

#[derive(Args)]
pub struct CommonArgs {
    /// Show the browser window while crawling
    #[arg(long)]
    pub headful: bool,
    /// Browser pages opened in parallel (1-8)
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u8).range(1..=8))]
    pub concurrency: u8,
    /// Path to chrome.exe or msedge.exe (found automatically if omitted)
    #[arg(long, env = "CHROME_PATH")]
    pub chrome_path: Option<PathBuf>,
    /// Use an already-running browser at this DevTools address instead of starting Chrome,
    /// e.g. Blood Browser: http://127.0.0.1:9222
    #[arg(long, env = "BROWSER_URL")]
    pub browser_url: Option<String>,
    /// Folder for the leads database
    #[arg(long, default_value = "data")]
    pub data_dir: PathBuf,
    /// Folder for Excel reports
    #[arg(long, default_value = "output")]
    pub output_dir: PathBuf,
}

impl CommonArgs {
    pub fn into_settings(self) -> Settings {
        Settings {
            headless: !self.headful,
            concurrency: self.concurrency as usize,
            chrome_path: self.chrome_path,
            browser_url: self.browser_url,
            data_dir: self.data_dir,
            output_dir: self.output_dir,
        }
    }
}
