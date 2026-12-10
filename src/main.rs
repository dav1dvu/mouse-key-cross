#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::net::{IpAddr, SocketAddr};

use anyhow::{bail, Context, Result};

use mouse_key_cross::protocol::Edge;
use mouse_key_cross::transport::{DEFAULT_DATA_PORT, DEFAULT_DISCOVERY_PORT};

enum Mode {
    Gui {
        autostart: bool,
    },
    Host {
        peer: Option<SocketAddr>,
        edge: Edge,
        port: u16,
        discovery_port: u16,
    },
    Client {
        port: u16,
        discovery_port: u16,
    },
    Help,
}

fn print_usage() {
    println!("mouse-key-cross v0.2.0 - Minimalist Windows LAN/Wi-Fi Mouse, Keyboard, Audio & Clipboard Sharing");
    println!();
    println!("GUI MODE (Default):");
    println!("  mouse-key-cross.exe                   Open Minimalist UI");
    println!("  mouse-key-cross.exe --autostart       Start with Windows (60s auto-search, then minimize to tray)");
    println!();
    println!("HEADLESS CLI MODE (Legacy / Advanced):");
    println!("  mouse-key-cross.exe client [--port 24800]");
    println!("  mouse-key-cross.exe host [--edge right|left|top|bottom] [--peer <IP>] [--port 24800]");
}

fn parse_args() -> Result<Mode> {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        return Ok(Mode::Gui { autostart: false });
    };

    match cmd.to_ascii_lowercase().as_str() {
        "--autostart" => Ok(Mode::Gui { autostart: true }),
        "gui" | "ui" => Ok(Mode::Gui { autostart: false }),
        "-h" | "--help" | "help" => Ok(Mode::Help),
        "host" | "server" => {
            let mut edge = Edge::Right;
            let mut port = DEFAULT_DATA_PORT;
            let mut discovery_port = DEFAULT_DISCOVERY_PORT;
            let mut peer_raw: Option<String> = None;

            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--edge" | "-e" => {
                        let val = args.next().context("missing value for --edge")?;
                        edge = Edge::parse_str(&val).with_context(|| {
                            format!("invalid --edge '{val}', expected: right, left, top, bottom")
                        })?;
                    }
                    "--peer" | "-p" => {
                        peer_raw = Some(args.next().context("missing value for --peer")?);
                    }
                    "--port" => {
                        let val = args.next().context("missing value for --port")?;
                        port = val.parse().context("invalid --port number")?;
                    }
                    "--discovery-port" => {
                        let val = args.next().context("missing value for --discovery-port")?;
                        discovery_port = val.parse().context("invalid --discovery-port number")?;
                    }
                    "-h" | "--help" => return Ok(Mode::Help),
                    other => bail!("unknown argument: {other}"),
                }
            }

            let peer = match peer_raw {
                Some(raw) => {
                    if let Ok(sock_addr) = raw.parse::<SocketAddr>() {
                        Some(sock_addr)
                    } else if let Ok(ip) = raw.parse::<IpAddr>() {
                        Some(SocketAddr::new(ip, port))
                    } else {
                        bail!("invalid --peer address '{raw}', expected IP or IP:PORT");
                    }
                }
                None => None,
            };

            Ok(Mode::Host {
                peer,
                edge,
                port,
                discovery_port,
            })
        }
        "client" => {
            let mut port = DEFAULT_DATA_PORT;
            let mut discovery_port = DEFAULT_DISCOVERY_PORT;

            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--port" => {
                        let val = args.next().context("missing value for --port")?;
                        port = val.parse().context("invalid --port number")?;
                    }
                    "--discovery-port" => {
                        let val = args.next().context("missing value for --discovery-port")?;
                        discovery_port = val.parse().context("invalid --discovery-port number")?;
                    }
                    "-h" | "--help" => return Ok(Mode::Help),
                    other => bail!("unknown argument: {other}"),
                }
            }

            Ok(Mode::Client {
                port,
                discovery_port,
            })
        }
        other => bail!("unknown argument '{other}'. Use --help for usage."),
    }
}

fn main() -> Result<()> {
    match parse_args()? {
        Mode::Gui { autostart } => mouse_key_cross::ui::run_gui(autostart),
        Mode::Help => {
            print_usage();
            Ok(())
        }
        Mode::Host {
            peer,
            edge,
            port,
            discovery_port,
        } => {
            #[cfg(windows)]
            {
                mouse_key_cross::host::run_host(mouse_key_cross::host::HostConfig {
                    peer,
                    port,
                    discovery_port,
                    edge,
                })
            }
            #[cfg(not(windows))]
            {
                let _ = (peer, edge, port, discovery_port);
                bail!("mouse-key-cross host mode requires Windows");
            }
        }
        Mode::Client {
            port,
            discovery_port,
        } => {
            #[cfg(windows)]
            {
                mouse_key_cross::client::run_client(mouse_key_cross::client::ClientConfig {
                    port,
                    discovery_port,
                })
            }
            #[cfg(not(windows))]
            {
                let _ = (port, discovery_port);
                bail!("mouse-key-cross client mode requires Windows");
            }
        }
    }
}
