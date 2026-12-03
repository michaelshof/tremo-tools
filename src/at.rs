//! Dragino-style AT command session over USB-TTL UART (LHT65N/S: 9600 8N1).
//!
//! Observed LHT65N v1.5.8 behaviour:
//! - After reset, device prints `Enter Password to Active AT Commands`
//! - Password is sent as bare digits (default `123456`) + CR
//! - Locked AT commands reply with `Incorrect Password`
//! - Sending the password before that prompt often yields `AT_ERROR`

use std::io::{Read, Write};
use std::thread;
use std::time::{Duration, Instant};

use serialport::{ClearBuffer, SerialPort};
use thiserror::Error;

pub const DEFAULT_AT_BAUD: u32 = 9600;
pub const DEFAULT_AT_PASSWORD: &str = "123456";

#[derive(Debug, Error)]
pub enum AtError {
    #[error("serial I/O: {0}")]
    Serial(#[from] serialport::Error),
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("timeout waiting for AT response")]
    Timeout,
    #[error("AT error: {0}")]
    Command(String),
    #[error("{0}")]
    Protocol(String),
}

pub type Result<T> = std::result::Result<T, AtError>;

#[derive(Clone, Copy, Debug)]
pub enum LineEnding {
    Cr,
    Lf,
    CrLf,
}

impl LineEnding {
    pub fn as_bytes(self) -> &'static [u8] {
        match self {
            Self::Cr => b"\r",
            Self::Lf => b"\n",
            Self::CrLf => b"\r\n",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AtResponse {
    /// Full text returned by the device (including status line).
    pub raw: String,
    /// Lines before the final status (`OK` / `AT_*` / `Incorrect Password`).
    pub body: String,
    pub status: String,
    pub ok: bool,
}

pub struct AtSession {
    port: Box<dyn SerialPort>,
    eol: LineEnding,
    timeout: Duration,
    verbose: bool,
}

impl AtSession {
    pub fn open(port_name: &str, baud: u32, timeout: Duration, verbose: bool) -> Result<Self> {
        let port = serialport::new(port_name, baud)
            .timeout(Duration::from_millis(50))
            .open()?;
        Ok(Self {
            port,
            // LHT65N accepts CR; CRLF can produce spurious AT_ERROR on some builds.
            eol: LineEnding::Cr,
            timeout,
            verbose,
        })
    }

    pub fn set_line_ending(&mut self, eol: LineEnding) {
        self.eol = eol;
    }

    pub fn drain_input(&mut self) -> Result<()> {
        let _ = self.port.clear(ClearBuffer::Input);
        let mut buf = [0u8; 256];
        for _ in 0..40 {
            match self.port.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn write_line(&mut self, line: &str) -> Result<()> {
        if self.verbose {
            eprintln!(">> {line}");
        }
        self.port.write_all(line.as_bytes())?;
        self.port.write_all(self.eol.as_bytes())?;
        self.port.flush()?;
        Ok(())
    }

    fn read_for(&mut self, duration: Duration) -> Result<String> {
        let deadline = Instant::now() + duration;
        let mut raw = String::new();
        let mut buf = [0u8; 256];
        while Instant::now() < deadline {
            match self.port.read(&mut buf) {
                Ok(0) => thread::sleep(Duration::from_millis(10)),
                Ok(n) => raw.push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e.into()),
            }
        }
        if self.verbose && !raw.is_empty() {
            eprintln!("<<\n{}", raw.trim_end());
        }
        Ok(raw)
    }

    fn read_until_status(&mut self) -> Result<AtResponse> {
        let deadline = Instant::now() + self.timeout;
        let mut raw = String::new();
        let mut buf = [0u8; 256];

        loop {
            if Instant::now() >= deadline {
                if self.verbose && !raw.is_empty() {
                    eprintln!("<< (timeout)\n{}", raw.trim_end());
                }
                // Some password failures arrive without a classic AT_* trailer.
                if let Some(resp) = try_parse_response(&raw) {
                    if resp.ok {
                        return Ok(resp);
                    }
                    return Err(AtError::Command(resp.status));
                }
                if raw.to_ascii_lowercase().contains("incorrect password") {
                    return Err(AtError::Command("Incorrect Password".into()));
                }
                return Err(AtError::Timeout);
            }

            match self.port.read(&mut buf) {
                Ok(0) => thread::sleep(Duration::from_millis(10)),
                Ok(n) => {
                    raw.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if let Some(resp) = try_parse_response(&raw) {
                        if self.verbose {
                            eprintln!("<<\n{}", resp.raw.trim_end());
                        }
                        if resp.ok {
                            return Ok(resp);
                        }
                        return Err(AtError::Command(resp.status));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Reset MCU (`ATZ`) and wait for the password prompt / boot banner.
    pub fn reset_and_wait_prompt(&mut self) -> Result<String> {
        self.drain_input()?;
        self.write_line("ATZ")?;
        // Bootloader banner + app boot can take a moment.
        let boot = self.read_for(Duration::from_millis(2500))?;
        Ok(boot)
    }

    fn send_password_and_read(&mut self, password: &str) -> Result<String> {
        self.drain_input()?;
        self.write_line(password)?;
        self.read_for(Duration::from_millis(800))
    }

    fn verify_unlocked(&mut self) -> Result<AtResponse> {
        match self.get("TDC") {
            Ok(resp) => Ok(AtResponse {
                raw: resp.raw.clone(),
                body: if resp.body.is_empty() {
                    "AT commands unlocked".into()
                } else {
                    format!("AT commands unlocked\n{}", resp.body)
                },
                status: "OK".into(),
                ok: true,
            }),
            Err(AtError::Command(status)) if status.to_ascii_lowercase().contains("incorrect") => {
                Err(AtError::Command(
                    "Incorrect Password (check --password / sticker PIN)".into(),
                ))
            }
            Err(e) => Err(e),
        }
    }

    /// Unlock AT mode.
    ///
    /// 1. Try password alone (device replies `Correct Password` when accepted)
    /// 2. If that fails, `ATZ`, wait for boot/prompt, then password again
    /// 3. Verify with `AT+TDC=?`
    pub fn unlock(&mut self, password: &str) -> Result<AtResponse> {
        let pw_echo = self.send_password_and_read(password)?;
        let lower = pw_echo.to_ascii_lowercase();
        if lower.contains("correct password") && !lower.contains("incorrect") {
            return self.verify_unlocked();
        }

        if self.verbose {
            eprintln!("password not accepted yet; resetting with ATZ…");
        }
        let boot = self.reset_and_wait_prompt()?;
        if self.verbose {
            eprintln!("boot banner captured ({} bytes)", boot.len());
        }
        thread::sleep(Duration::from_millis(400));
        let pw_echo = self.send_password_and_read(password)?;
        let lower = pw_echo.to_ascii_lowercase();
        if lower.contains("incorrect password") {
            return Err(AtError::Command(
                "Incorrect Password (check --password / sticker PIN)".into(),
            ));
        }
        if pw_echo.lines().any(|l| l.trim() == "AT_ERROR")
            && !lower.contains("correct password")
        {
            return Err(AtError::Protocol(
                "device returned AT_ERROR for password after reset".into(),
            ));
        }
        self.verify_unlocked()
    }

    /// Send one AT command (without trailing EOL) and wait for `OK` / error status.
    pub fn command(&mut self, cmd: &str) -> Result<AtResponse> {
        let cmd = cmd.trim();
        if cmd.is_empty() {
            return Err(AtError::Protocol("empty command".into()));
        }
        self.drain_input()?;
        self.write_line(cmd)?;
        self.read_until_status()
    }

    pub fn get(&mut self, name: &str) -> Result<AtResponse> {
        let name = normalize_cmd_name(name);
        self.command(&format!("AT+{name}=?"))
    }

    pub fn set(&mut self, name: &str, value: &str) -> Result<AtResponse> {
        let name = normalize_cmd_name(name);
        self.command(&format!("AT+{name}={value}"))
    }

    pub fn run(&mut self, name: &str) -> Result<AtResponse> {
        let name = normalize_cmd_name(name);
        // VER is historically invoked without =?
        if name == "VER" || name == "CFG" || name == "BAT" {
            return self.command(&format!("AT+{name}"));
        }
        self.command(&format!("AT+{name}"))
    }
}

fn normalize_cmd_name(name: &str) -> String {
    let n = name.trim().trim_start_matches("AT+").trim_start_matches("at+");
    n.to_ascii_uppercase()
}

fn is_status_line(line: &str) -> bool {
    let t = line.trim();
    t.eq_ignore_ascii_case("OK")
        || t.eq_ignore_ascii_case("Incorrect Password")
        || t.starts_with("AT_ERROR")
        || t.starts_with("AT_PARAM_ERROR")
        || t.starts_with("AT_BUSY_ERROR")
        || t.starts_with("AT_TEST_PARAM_OVERFLOW")
        || t.starts_with("AT_NO_NETWORK_JOINED")
        || t.starts_with("AT_RX_ERROR")
}

fn try_parse_response(raw: &str) -> Option<AtResponse> {
    if !(raw.contains('\n') || raw.contains('\r')) {
        return None;
    }
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = normalized.lines().collect();

    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let status = lines.last()?.trim();
    if !is_status_line(status) {
        // Incomplete until a known trailer arrives.
        return None;
    }

    // Require the status line to be terminated in the stream when possible.
    let status_pos = raw.rfind(status)?;
    let after = &raw[status_pos + status.len()..];
    if !after.is_empty() && !after.starts_with('\r') && !after.starts_with('\n') {
        return None;
    }

    let body = lines[..lines.len() - 1]
        .iter()
        .map(|l| l.trim_end())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let ok = status.eq_ignore_ascii_case("OK");
    Some(AtResponse {
        raw: raw.to_string(),
        body,
        status: status.to_string(),
        ok,
    })
}

pub fn list_ports() -> Result<Vec<String>> {
    let ports = serialport::available_ports()?;
    Ok(ports.into_iter().map(|p| p.port_name).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_simple_ok() {
        let r = try_parse_response("30000\r\nOK\r\n").unwrap();
        assert!(r.ok);
        assert_eq!(r.body, "30000");
        assert_eq!(r.status, "OK");
    }

    #[test]
    fn parse_incorrect_password() {
        let r = try_parse_response("Incorrect Password\n\r").unwrap();
        assert!(!r.ok);
        assert!(r.status.to_ascii_lowercase().contains("incorrect"));
    }

    #[test]
    fn parse_error() {
        let r = try_parse_response("AT_PARAM_ERROR\r\n").unwrap();
        assert!(!r.ok);
        assert_eq!(r.status, "AT_PARAM_ERROR");
    }
}
