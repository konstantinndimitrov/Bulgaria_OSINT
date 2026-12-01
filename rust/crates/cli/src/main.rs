//! Команден ред (bgosint/__main__.py). Пренесени досега: serve, adduser.
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "bgosint", about = "bulgaria_osint")]
struct Cli {
    #[arg(long, env = "BGOSINT_DB", default_value = "bgosint.db", global = true)]
    db: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// уеб интерфейсът
    Serve {
        #[arg(long, default_value = "127.0.0.1:8002")]
        addr: SocketAddr,
        /// само публичните страници без вход (BGOSINT_PUBLIC=1)
        #[arg(long)]
        public: bool,
        /// папката с templates/ и static/ (по подразбиране bgosint/ в проекта)
        #[arg(long, env = "BGOSINT_WEB")]
        web: Option<PathBuf>,
    },
    /// добавя потребител; след първия приложението изисква вход
    Adduser { name: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt().init();
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Serve { addr, public, web } => {
            let web_dir = web.unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../bgosint"));
            if !web_dir.join("templates").is_dir() {
                bail!("Няма шаблони в {}: задайте --web", web_dir.display());
            }
            let public = public || std::env::var("BGOSINT_PUBLIC").as_deref() == Ok("1");
            bgosint_web::serve(bgosint_web::Config { db: cli.db, public, web_dir }, addr).await
        }
        Cmd::Adduser { name } => {
            let conn = bgosint_core::connect(&cli.db)?;
            let password = rpassword::prompt_password(format!("Парола за {name}: "))?;
            bgosint_core::users::add(&conn, &name, &password)?;
            println!("Потребителят {name} е добавен. Приложението вече изисква вход.");
            Ok(())
        }
    }
}
