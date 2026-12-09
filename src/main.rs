use std::net::{IpAddr, SocketAddr};

use anyhow::{bail, Context, Result};

use mouse_key_cross::protocol::Edge;
use mouse_key_cross::transport::{DEFAULT_DATA_PORT, DEFAULT_DISCOVERY_PORT};

enum Mode {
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
    println!("mouse-key-cross v0.1.0 - Chia se chuot & ban phim sieu thap do tre qua Wi-Fi/LAN");
    println!();
    println!("CACH DUNG:");
    println!("  Tren Lap B (may nhan dieu khien):");
    println!("    mouse-key-cross.exe client [--port 24800]");
    println!();
    println!("  Tren Lap A (may cam chuot & ban phim):");
    println!("    mouse-key-cross.exe host [--edge right|left|top|bottom] [--peer <IP_LAP_B>] [--port 24800]");
    println!();
    println!("VI DU:");
    println!("  Lap B:  mouse-key-cross.exe client");
    println!("  Lap A:  mouse-key-cross.exe host                       (tu tim Lap B, mac dinh mep PHAI)");
    println!("  Lap A:  mouse-key-cross.exe host --edge left           (Lap B o ben TRAI)");
    println!("  Lap A:  mouse-key-cross.exe host --peer 192.168.1.25   (ket noi thang IP Lap B)");
    println!();
    println!("PHIM TAT KHAN CAP (tren Lap A):");
    println!("  Ctrl+Alt+F12 | Ctrl+Alt+Backspace | Pause : Thu hoi chuot & ban phim ve Lap A ngay lap tuc");
    println!("  (Tu dong thu hoi sau 1.2s hoac ngay lap tuc neu Lap B tat/mat ket noi)");
}

fn parse_args() -> Result<Mode> {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        return Ok(Mode::Help);
    };

    match cmd.to_ascii_lowercase().as_str() {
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
        other => bail!("unknown mode '{other}'. Expected 'host' or 'client'. Use --help for usage."),
    }
}

fn main() -> Result<()> {
    match parse_args()? {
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
