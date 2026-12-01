mod auth;
mod backend;
mod graph;
mod headset;
mod tray;
mod ui;

fn main() -> anyhow::Result<()> {
    let argument = std::env::args().nth(1);
    if argument.as_deref() == Some("--status") {
        return tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let mut connection = headset::Headset::connect().await?;
                let state = backend::snapshot(&mut connection).await?;
                println!("Playback: {:?}", state.playback);
                println!("Noise control: {:?}", state.noise.map(|noise| noise.mode()));
                println!("EQ preset: {:?}", state.equalizer.map(|eq| eq.current));
                println!("Battery: {:?}", state.battery);
                println!(
                    "Codec: {:?}",
                    state.audio.and_then(|audio| audio.active_codec())
                );
                Ok(())
            });
    }
    anyhow::ensure!(
        argument.as_deref().is_none_or(|arg| arg == "--tray"),
        "Usage: jbuds-control [--tray | --status]"
    );
    ui::run(argument.is_some());
    Ok(())
}
