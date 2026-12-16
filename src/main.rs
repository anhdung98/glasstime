#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod clock;
mod config;
mod feed;
mod font;
mod gpu;
mod picture;
mod platform;
mod render;
mod surface;
mod tray;
mod ui;

use anyhow::{Context, Result, bail};

const HELP: &str = "\
Glasstime - a live clock wallpaper

  glasstime                    start, or open the settings if already running
  glasstime --settings         start with the settings window open
  glasstime --config <file>    use another settings file
  glasstime --capture <dir>    save a picture of every settings tab, for the docs
  glasstime --exit-after <s>   quit after some seconds, for testing
  glasstime render ...         draw to PNG files; see `glasstime render --help`";

fn main() {
    platform::init();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("glasstime=info"))
        .init();
    if let Err(err) = start() {
        log::error!("{err:#}");
        std::process::exit(1);
    }
}

fn start() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "render") {
        return render::run(&args[1..]);
    }
    let mut options = app::Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--settings" => options.settings = true,
            "--config" => {
                options.config = Some(args.next().context("--config needs a file")?.into())
            }
            "--capture" => {
                options.capture = Some(args.next().context("--capture needs a folder")?.into())
            }
            "--exit-after" => {
                options.exit_after =
                    Some(args.next().context("--exit-after needs seconds")?.parse()?);
            }
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            _ => bail!("unknown option {arg}\n\n{HELP}"),
        }
    }
    app::run(options)
}
