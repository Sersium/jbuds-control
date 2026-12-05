# JBuds Control

A native Rust/GTK app for the JLab JBuds Lux ANC on Linux. Switch Music and Movie Mode, control ANC and Be Aware, set the Bluetooth codec, and edit the headset’s 10-band equalizer. The tray menu gives you quick access to the same settings.

<img src="screenshots/controls.png" alt="JBuds Control with the Signature EQ curve" width="270"> <img src="screenshots/equalizer.png" alt="Bass Boost EQ curve" width="270"> <img src="screenshots/custom.png" alt="Editable Custom EQ curve and gain controls" width="270">

## Build and install

Requires Rust, GTK 4.10 or newer, BlueZ, D-Bus development headers, and pkg-config. Install `pactl` for codec switching and `pw-cli` on PipeWire for the AAC reconnect fix. Tray mode uses a StatusNotifier-compatible desktop such as KDE Plasma.

```sh
cargo build --locked --release
data="${XDG_DATA_HOME:-$HOME/.local/share}"
install -Dm755 target/release/jbuds-control "$HOME/.local/bin/jbuds-control"
install -Dm644 assets/io.github.sersium.JBudsControl.desktop "$data/applications/io.github.sersium.JBudsControl.desktop"
install -Dm644 assets/io.github.sersium.JBudsControl.png "$data/icons/hicolor/128x128/apps/io.github.sersium.JBudsControl.png"
```

Pair and connect the headphones in Linux Bluetooth settings, then open **JBuds Control** from the app menu. To start in the tray, run `~/.local/bin/jbuds-control --tray`. Close the window with **X** to keep it running in the tray. Right-click the tray icon to switch settings or quit.

To keep the AAC reconnect fix available after login on KDE Plasma or another desktop that uses systemd for XDG autostart, quit any running copy and enable the tray service:

```sh
config="${XDG_CONFIG_HOME:-$HOME/.config}"
install -Dm644 assets/jbuds-control.service "$config/systemd/user/jbuds-control.service"
systemctl --user daemon-reload
systemctl --user enable --now jbuds-control.service
```

Select **Signature**, **Balanced**, or **Bass Boost** to see its curve. Select **Custom**, drag a band, then click **Apply custom EQ** to save your curve to the headset. The graph also supports arrow keys and numeric entry.
