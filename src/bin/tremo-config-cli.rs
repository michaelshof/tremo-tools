//! Configure Dragino LHT65N/S (and similar) over USB-TTL AT commands.

use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use tremo_tools::at::{
    list_ports, AtSession, LineEnding, DEFAULT_AT_BAUD, DEFAULT_AT_PASSWORD,
};

#[derive(Parser, Debug)]
#[command(
    name = "tremo-config-cli",
    version,
    about = "Configure LHT65N/S via USB serial AT commands",
    long_about = "Talks to Dragino LHT65N/S over USB-TTL UART using AT commands.\n\
Default serial settings: 9600 8N1, CR line endings.\n\
Unlock flow: ATZ (reset) → send password (default 123456; some units use the sticker PIN) → AT commands.\n\n\
Examples:\n  \
  tremo-config-cli -p /dev/cu.usbserial-XXX unlock\n  \
  tremo-config-cli -p /dev/cu.usbserial-XXX get TDC\n  \
  tremo-config-cli -p /dev/cu.usbserial-XXX set TDC 60000\n  \
  tremo-config-cli -p /dev/cu.usbserial-XXX cfg\n  \
  tremo-config-cli -p /dev/cu.usbserial-XXX cmd AT+VER"
)]
struct Cli {
    /// Serial port path
    #[arg(short, long, global = true)]
    port: Option<String>,

    /// Baud rate (LHT65N AT console is 9600)
    #[arg(short, long, global = true, default_value_t = DEFAULT_AT_BAUD)]
    baud: u32,

    /// AT unlock password
    #[arg(long, global = true, default_value = DEFAULT_AT_PASSWORD)]
    password: String,

    /// Skip sending the unlock password
    #[arg(long, global = true)]
    no_unlock: bool,

    /// Response timeout in milliseconds
    #[arg(long, global = true, default_value_t = 3000)]
    timeout_ms: u64,

    /// Line ending sent after each command (LHT65N prefers CR)
    #[arg(long, global = true, value_enum, default_value_t = Eol::Cr)]
    eol: Eol,

    /// Print TX/RX on stderr
    #[arg(long, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Eol {
    Cr,
    Lf,
    Crlf,
}

impl From<Eol> for LineEnding {
    fn from(value: Eol) -> Self {
        match value {
            Eol::Cr => LineEnding::Cr,
            Eol::Lf => LineEnding::Lf,
            Eol::Crlf => LineEnding::CrLf,
        }
    }
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// List serial ports
    Ports,

    /// Send password to unlock AT mode
    Unlock,

    /// Print all configuration (AT+CFG)
    Cfg,

    /// Get a parameter (AT+NAME=?)
    Get {
        /// Command name, e.g. TDC, DEUI, EXT
        name: String,
    },

    /// Set a parameter (AT+NAME=value)
    Set {
        name: String,
        value: String,
    },

    /// Run a command with no value (AT+NAME)
    Run {
        name: String,
    },

    /// Send a raw line (e.g. AT+TDC=? or ATZ)
    Cmd {
        /// Full command text
        #[arg(required = true, num_args = 1.., trailing_var_arg = true)]
        text: Vec<String>,
    },

    /// Get or set uplink interval in ms (AT+TDC)
    Tdc {
        /// New interval in milliseconds
        ms: Option<u32>,
    },

    /// Read firmware version (AT+VER)
    Ver,

    /// Read battery voltage in mV (AT+BAT)
    Bat,

    /// Read sensors over UART without uplink (AT+GETSENSORVALUE=0)
    Sensor,

    /// Join LoRaWAN network (AT+JOIN)
    Join,

    /// Reset MCU (ATZ)
    Reset,

    /// Leave AT mode (AT+DISAT)
    Disat,
}

fn require_port(port: &Option<String>) -> Result<&str> {
    port.as_deref()
        .context("missing --port (use `tremo-config-cli ports`)")
}

fn open_session(cli: &Cli) -> Result<AtSession> {
    let port = require_port(&cli.port)?;
    let mut session = AtSession::open(
        port,
        cli.baud,
        Duration::from_millis(cli.timeout_ms),
        cli.verbose,
    )
    .with_context(|| format!("open serial port {port}"))?;
    session.set_line_ending(cli.eol.into());
    if !cli.no_unlock {
        ensure_unlocked(&mut session, &cli.password)?;
    }
    Ok(session)
}

/// Prefer an already-open AT session (5‑minute window). Only ATZ+password when locked.
fn ensure_unlocked(session: &mut AtSession, password: &str) -> Result<()> {
    match session.get("TDC") {
        Ok(_) => Ok(()),
        Err(tremo_tools::at::AtError::Command(status))
            if status.to_ascii_lowercase().contains("incorrect")
                || status.contains("AT_ERROR")
                || status.contains("AT_PARAM_ERROR") =>
        {
            session
                .unlock(password)
                .context("unlock AT mode (ATZ + password)")?;
            Ok(())
        }
        Err(tremo_tools::at::AtError::Timeout) => {
            // Quiet/locked/noise — try full unlock once.
            session
                .unlock(password)
                .context("unlock AT mode (ATZ + password)")?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

fn print_response(resp: &tremo_tools::at::AtResponse) {
    if !resp.body.is_empty() {
        println!("{}", resp.body);
    }
    println!("{}", resp.status);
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
        Commands::Unlock => {
            let port = require_port(&cli.port)?;
            let mut session = AtSession::open(
                port,
                cli.baud,
                Duration::from_millis(cli.timeout_ms),
                cli.verbose,
            )?;
            session.set_line_ending(cli.eol.into());
            let resp = session.unlock(&cli.password)?;
            print_response(&resp);
        }
        Commands::Cfg => {
            let mut s = open_session(&cli)?;
            print_response(&s.run("CFG")?);
        }
        Commands::Get { name } => {
            let mut s = open_session(&cli)?;
            print_response(&s.get(name)?);
        }
        Commands::Set { name, value } => {
            let mut s = open_session(&cli)?;
            print_response(&s.set(name, value)?);
        }
        Commands::Run { name } => {
            let mut s = open_session(&cli)?;
            print_response(&s.run(name)?);
        }
        Commands::Cmd { text } => {
            let cmd = text.join(" ");
            if !(cmd.eq_ignore_ascii_case("ATZ")
                || cmd.to_ascii_uppercase().starts_with("AT+")
                || cmd.chars().all(|c| c.is_ascii_digit()))
            {
                bail!("command should look like AT+…, ATZ, or a numeric password");
            }
            let mut s = open_session(&cli)?;
            // If user already included unlock via password-only cmd, avoid double unlock noise:
            // open_session unlocks first; raw password as cmd is still allowed with --no-unlock.
            print_response(&s.command(&cmd)?);
        }
        Commands::Tdc { ms } => {
            let mut s = open_session(&cli)?;
            let resp = match ms {
                Some(v) => s.set("TDC", &v.to_string())?,
                None => s.get("TDC")?,
            };
            print_response(&resp);
        }
        Commands::Ver => {
            let mut s = open_session(&cli)?;
            // LHT65N wants AT+VER=? (AT+VER alone → AT_PARAM_ERROR).
            print_response(&s.get("VER")?);
        }
        Commands::Bat => {
            let mut s = open_session(&cli)?;
            print_response(&s.get("BAT")?);
        }
        Commands::Sensor => {
            let mut s = open_session(&cli)?;
            print_response(&s.set("GETSENSORVALUE", "0")?);
        }
        Commands::Join => {
            let mut s = open_session(&cli)?;
            print_response(&s.run("JOIN")?);
        }
        Commands::Reset => {
            let mut s = open_session(&cli)?;
            // ATZ often reboots without a clean OK; treat timeout as success-ish.
            match s.command("ATZ") {
                Ok(resp) => print_response(&resp),
                Err(tremo_tools::at::AtError::Timeout) => {
                    println!("RESET_SENT");
                }
                Err(e) => return Err(e.into()),
            }
        }
        Commands::Disat => {
            let mut s = open_session(&cli)?;
            print_response(&s.run("DISAT")?);
        }
    }

    Ok(())
}
