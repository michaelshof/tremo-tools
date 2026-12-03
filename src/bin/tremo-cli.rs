use tremo_tools::loader::{list_ports, TremoLoader, DEFAULT_BAUD};

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};



#[derive(Parser, Debug)]
#[command(
    name = "tremo-cli",
    version,
    about = "Cross-platform ASR6601 / Tremo UART bootloader CLI (TremoProgrammer-compatible)",
    long_about = "Talks to the on-chip UART bootloader used by TremoProgrammer / ASR6601 devices \
(e.g. Dragino LHT65N). Wiring for auto-boot: DTR→GPIO2, RTS→RESET, TX/RX crossed.\n\n\
Flash addresses:\n  \
  0x08000000  firmware that includes the bootloader\n  \
  0x0800D000  working firmware only (bootloader already on chip)"
)]
struct Cli {
    /// Serial port path (e.g. /dev/cu.usbserial-*, COM3)
    #[arg(short, long, global = true)]
    port: Option<String>,

    /// Baud rate after connect (bootloader default is 921600)
    #[arg(short, long, global = true, default_value_t = DEFAULT_BAUD)]
    baud: u32,

    /// Print framed request/response hex
    #[arg(long, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// List available serial ports
    Ports,

    /// Enter bootloader and SYNC (smoke test)
    Connect,

    /// Read chip serial number
    ReadSn,

    /// Read bootloader version word
    Version,

    /// Erase flash range
    Erase {
        /// Start address (hex or decimal), default 0x08000000
        #[arg(value_parser = parse_u32, default_value = "0x08000000")]
        address: u32,
        /// Size in bytes
        #[arg(value_parser = parse_u32)]
        size: u32,
    },

    /// Erase, flash (512-byte chunks), verify, reboot
    Flash {
        /// Flash address: 0x08000000 = with bootloader, 0x0800D000 = app only
        #[arg(
            value_parser = parse_u32,
            default_value = "0x08000000",
            long_help = "Destination address (hex or decimal).\n\
Burning firmware with bootloader → 0x08000000 (default).\n\
Burning working firmware without bootloader → 0x0800D000."
        )]
        address: u32,
        /// Firmware .bin path
        file: PathBuf,
    },

    /// Jump to address
    Jump {
        /// Jump address (often 0x08000000 or 0x0800D000)
        #[arg(value_parser = parse_u32, default_value = "0x08000000")]
        address: u32,
    },

    /// Send CMD_REBOOT (mode 0 = as TremoProgrammer after download)
    Reboot {
        #[arg(default_value_t = 0)]
        mode: u8,
    },
}

fn parse_u32(s: &str) -> std::result::Result<u32, String> {
    let t = s.trim();
    if let Some(hex) = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).map_err(|e| e.to_string())
    } else {
        t.parse::<u32>().map_err(|e| e.to_string())
    }
}

fn require_port(port: &Option<String>) -> Result<&str> {
    port.as_deref()
        .context("missing --port (use `tremo-cli ports` to list devices)")
}

fn open_connected(cli: &Cli) -> Result<TremoLoader> {
    let port = require_port(&cli.port)?;
    let mut loader = TremoLoader::open(port, DEFAULT_BAUD, cli.verbose)
        .with_context(|| format!("open serial port {port}"))?;
    loader.connect(3)?;
    if cli.baud != DEFAULT_BAUD {
        loader.set_baudrate(cli.baud)?;
    } else {
        // Match official tremo_loader.py: always send BAUDRATE after connect.
        loader.set_baudrate(cli.baud)?;
    }
    Ok(loader)
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match &cli.command {
        Commands::Ports => {
            let ports = list_ports()?;
            if ports.is_empty() {
                println!("No serial ports found");
            } else {
                for p in ports {
                    println!("{p}");
                }
            }
        }
        Commands::Connect => {
            let _ = open_connected(&cli)?;
        }
        Commands::ReadSn => {
            let mut loader = open_connected(&cli)?;
            let sn = loader.read_sn()?;
            println!("The SN is: {}", hex::encode(sn));
        }
        Commands::Version => {
            let mut loader = open_connected(&cli)?;
            let v = loader.read_version()?;
            println!("Bootloader version: 0x{v:08X} ({v})");
        }
        Commands::Erase { address, size } => {
            let mut loader = open_connected(&cli)?;
            loader.erase(*address, *size)?;
            println!("Erase successfully");
        }
        Commands::Flash { address, file } => {
            if !file.is_file() {
                bail!("firmware file not found: {}", file.display());
            }
            let mut loader = open_connected(&cli)?;
            loader.program_file(*address, file)?;
        }
        Commands::Jump { address } => {
            let mut loader = open_connected(&cli)?;
            loader.jump(*address)?;
            println!("Jump successfully");
        }
        Commands::Reboot { mode } => {
            let mut loader = open_connected(&cli)?;
            loader.reboot(*mode)?;
            println!("Reboot successfully");
        }
    }

    Ok(())
}
