//! `penguin-mail-mcp`: Penguin Mail's tools for external agents, over
//! MCP on stdio. The server reads the same store as Penguin Mail and
//! connects accounts with the keyring's secrets; it never prints secrets,
//! and it sends, files, or drafts nothing without a tool call asking it to.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use mailrs_mcp::{Mail, MailServer};
use mailrs_store::Db;
use mailrs_sync::config::{Config, config_path, data_dir, migrate_old_dirs, secure_dirs};
use rmcp::{ServiceExt, transport::io::stdio};

fn main() -> Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .thread_stack_size(mailrs_sync::WORKER_STACK)
        .enable_all()
        .build()?
        .block_on(run())
}

async fn run() -> Result<()> {
    // async-imap logs passwords and mail at trace level; `quiet` drops
    // those lines whatever RUST_LOG says.
    tracing_subscriber::util::SubscriberInitExt::init(mailrs_imap::quiet(
        tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                    tracing_subscriber::EnvFilter::new("warn,mailrs_sync=info")
                }),
            )
            .finish(),
    ));
    match std::env::args().nth(1) {
        None => {}
        Some(arg) if arg == "--help" || arg == "-h" => {
            print!(
                "penguin-mail-mcp: Penguin Mail's tools for external agents, over MCP on stdio.\n\
                 \n\
                 Usage: penguin-mail-mcp [--help | --version]\n\
                 \n\
                 The server reads the same store as Penguin Mail. Point an MCP client at this\n\
                 binary; the README's MCP section shows how.\n"
            );
            return Ok(());
        }
        Some(arg) if arg == "--version" || arg == "-V" => {
            println!("penguin-mail-mcp {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some(arg) => bail!("unknown argument {arg:?}: penguin-mail-mcp takes no arguments"),
    }
    migrate_old_dirs();
    secure_dirs();
    let dir = data_dir()?;
    std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let db = Db::open(&dir.join("mailrs.db"))?;
    let config = load_config()?;
    let mail = Arc::new(Mail::open(db, config));
    let service = MailServer::new(mail).serve(stdio()).await?;
    let _ = service.waiting().await?;
    Ok(())
}

/// `config.toml`, or the defaults when there is none.
fn load_config() -> Result<Config> {
    let path = config_path()?;
    match Config::load(&path) {
        Ok(config) => Ok(config),
        Err(err) if err.is_missing() => Ok(Config::default()),
        Err(err) => Err(err.into()),
    }
}
