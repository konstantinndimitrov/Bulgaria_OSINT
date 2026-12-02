//! Команден ред (bgosint/__main__.py). Пренесени досега: serve, adduser, analyze, import.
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
    /// червени флагове, обръчи, роднини, посредници (и индексът за търсене)
    Analyze,
    /// само флаговете (както след решение на журналист): без роднините и обръчите
    Flags,
    /// внася източник: annexes (анекси от ЦАИС ЕОП, след `python -m bgosint eop`), concessions (НКР)
    Import {
        #[arg(value_enum)]
        source: Source,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Source {
    Annexes,
    AnnexNotices,
    Concessions,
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
        Cmd::Analyze => {
            let conn = bgosint_core::connect(&cli.db)?;
            let t = std::time::Instant::now();
            bgosint_core::analysis::reindex(&conn)?;
            bgosint_core::analysis::run(&conn, &|m| eprintln!("{m}"))?;
            eprintln!("анализ: {:.0} s", t.elapsed().as_secs_f64());
            Ok(())
        }
        Cmd::Flags => {
            let conn = bgosint_core::connect(&cli.db)?;
            let t = std::time::Instant::now();
            bgosint_core::analysis::refresh_flags(&conn)?;
            eprintln!("флагове: {:.0} s", t.elapsed().as_secs_f64());
            Ok(())
        }
        Cmd::Import { source } => {
            let conn = bgosint_core::connect(&cli.db)?;
            match source {
                Source::Annexes => eprintln!("анекси: {} договора", bgosint_ingest::annexes::run(&conn)?),
                Source::AnnexNotices => {
                    let n = tokio::task::block_in_place(|| bgosint_ingest::annex_notices::run(&conn))?;
                    eprintln!("обявления за анекси: {n}");
                }
                Source::Concessions => {
                    let (n, linked) = tokio::task::block_in_place(|| bgosint_ingest::concessions::run(&conn))?;
                    eprintln!("концесии: {n} партиди, {linked} свързани с фирма");
                }
            }
            Ok(())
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
