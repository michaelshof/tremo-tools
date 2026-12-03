//! ASR6601 / Tremo UART bootloader client.
//!
//! Recovered from TremoProgrammer_v0.8.exe (`tremo_loader.pyc`) and cross-checked
//! against the ASR6601 BootLoader communication notes.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::thread;
use std::time::Duration;

use byteorder::{LittleEndian, ReadBytesExt, WriteBytesExt};
use serialport::{ClearBuffer, SerialPort};
use thiserror::Error;

pub const DEFAULT_BAUD: u32 = 921_600;
/// Firmware image that includes the bootloader.
pub const DEFAULT_FLASH_ADDR: u32 = 0x0800_0000;
/// Working firmware only (bootloader already on chip).
pub const APP_FLASH_ADDR: u32 = 0x0800_D000;
pub const FLASH_CHUNK_SIZE: usize = 512;

const PKT_START: u8 = 0xFE;
const PKT_END: u8 = 0xEF;
const MAX_RSP_DATA: u16 = 512;

#[repr(u8)]
#[derive(Clone, Copy)]
#[allow(dead_code)] // full ASR6601 command set; not all wired to CLI yet
pub enum Cmd {
    Sync = 1,
    Jump = 2,
    Flash = 3,
    Erase = 4,
    Verify = 5,
    WrOtp = 6,
    RdOtp = 7,
    WrOpt0 = 8,
    RdOpt0 = 9,
    WrOpt1 = 10,
    RdOpt1 = 11,
    Reboot = 12,
    Sn = 13,
    WrReg = 14,
    RdReg = 15,
    Baudrate = 16,
    Version = 17,
}

#[derive(Debug, Error)]
pub enum LoaderError {
    #[error("serial I/O: {0}")]
    Serial(#[from] serialport::Error),
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Protocol(String),
}

pub type Result<T> = std::result::Result<T, LoaderError>;

pub struct TremoLoader {
    port: Box<dyn SerialPort>,
    verbose: bool,
}

impl TremoLoader {
    pub fn open(port_name: &str, baud: u32, verbose: bool) -> Result<Self> {
        let port = serialport::new(port_name, baud)
            .timeout(Duration::from_secs(5))
            .open()?;
        Ok(Self { port, verbose })
    }

    fn request(&mut self, cmd: Cmd, data: &[u8]) -> Result<()> {
        let mut pkt = Vec::with_capacity(4 + data.len() + 5);
        pkt.write_u8(PKT_START)?;
        pkt.write_u8(cmd as u8)?;
        pkt.write_u16::<LittleEndian>(data.len() as u16)?;
        pkt.extend_from_slice(data);
        let checksum = crc32fast::hash(&pkt);
        pkt.write_u32::<LittleEndian>(checksum)?;
        pkt.write_u8(PKT_END)?;

        if self.verbose {
            eprintln!("send: {}", hex::encode(&pkt));
        }

        self.port.clear(ClearBuffer::Input)?;
        self.port.write_all(&pkt)?;
        self.port.flush()?;
        Ok(())
    }

    fn wait_response(&mut self) -> Result<(u8, Vec<u8>)> {
        let mut header = [0u8; 4];
        self.port.read_exact(&mut header).map_err(|_| {
            LoaderError::Protocol("read response header timeout".into())
        })?;

        let mut cur = std::io::Cursor::new(header);
        let start = cur.read_u8()?;
        let status = cur.read_u8()?;
        let rsp_len = cur.read_u16::<LittleEndian>()?;

        if start != PKT_START {
            return Err(LoaderError::Protocol(format!(
                "wrong response start 0x{start:02X}"
            )));
        }
        if rsp_len > MAX_RSP_DATA {
            return Err(LoaderError::Protocol(format!(
                "response length {rsp_len} > {MAX_RSP_DATA}"
            )));
        }

        let mut remain = vec![0u8; rsp_len as usize + 5];
        self.port.read_exact(&mut remain).map_err(|_| {
            LoaderError::Protocol("read response data timeout".into())
        })?;

        let mut pkt = Vec::with_capacity(4 + remain.len());
        pkt.extend_from_slice(&header);
        pkt.extend_from_slice(&remain);

        if self.verbose {
            eprintln!("recv: {}", hex::encode(&pkt));
        }

        let body_end = 4 + rsp_len as usize;
        let mut tail = std::io::Cursor::new(&pkt[body_end..]);
        let crc = tail.read_u32::<LittleEndian>()?;
        let end = tail.read_u8()?;
        if end != PKT_END {
            return Err(LoaderError::Protocol(format!(
                "wrong response end 0x{end:02X}"
            )));
        }
        let expected = crc32fast::hash(&pkt[..body_end]);
        if crc != expected {
            return Err(LoaderError::Protocol(format!(
                "response crc mismatch: got 0x{crc:08X}, expected 0x{expected:08X}"
            )));
        }

        Ok((status, pkt[4..body_end].to_vec()))
    }

    fn expect_ok(&mut self, cmd: Cmd, data: &[u8], what: &str) -> Result<Vec<u8>> {
        self.request(cmd, data)?;
        let (status, rsp) = self.wait_response()?;
        if status != 0 {
            return Err(LoaderError::Protocol(format!(
                "{what} failed (status {status})"
            )));
        }
        Ok(rsp)
    }

    /// Enter bootloader: assert DTR (GPIO2) + pulse RTS (RESET), then SYNC.
    pub fn connect(&mut self, retry: u32) -> Result<()> {
        eprintln!("Connecting...");
        let mut last_error = None;
        for _ in 0..retry {
            self.hw_reset_boot()?;
            let _ = self.port.clear(ClearBuffer::All);
            match self.sync() {
                Ok(()) => {
                    eprintln!("Connected");
                    return Ok(());
                }
                Err(e) => {
                    last_error = Some(e);
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
        let _ = self.port.clear(ClearBuffer::All);
        Err(LoaderError::Protocol(format!(
            "connect failed: {}",
            last_error
                .map(|e| e.to_string())
                .unwrap_or_else(|| "unknown".into())
        )))
    }

    pub fn sync(&mut self) -> Result<()> {
        self.request(Cmd::Sync, &[])?;
        let _ = self.wait_response()?;
        Ok(())
    }

    /// Bootloader entry: DTR high (GPIO2=1), pulse RTS (reset).
    pub fn hw_reset_boot(&mut self) -> Result<()> {
        self.port.write_data_terminal_ready(true)?;
        self.port.write_request_to_send(true)?;
        thread::sleep(Duration::from_millis(100));
        self.port.write_request_to_send(false)?;
        thread::sleep(Duration::from_millis(100));
        self.port.write_data_terminal_ready(false)?;
        Ok(())
    }

    pub fn set_baudrate(&mut self, baud: u32) -> Result<()> {
        let mut data = Vec::with_capacity(4);
        data.write_u32::<LittleEndian>(baud)?;
        self.expect_ok(Cmd::Baudrate, &data, "set baudrate")?;
        self.port.set_baud_rate(baud)?;
        Ok(())
    }

    pub fn erase(&mut self, addr: u32, size: u32) -> Result<()> {
        let mut data = Vec::with_capacity(8);
        data.write_u32::<LittleEndian>(addr)?;
        data.write_u32::<LittleEndian>(size)?;
        self.expect_ok(Cmd::Erase, &data, "erase")?;
        Ok(())
    }

    pub fn flash_chunk(&mut self, addr: u32, image: &[u8]) -> Result<()> {
        let mut data = Vec::with_capacity(8 + image.len());
        data.write_u32::<LittleEndian>(addr)?;
        data.write_u32::<LittleEndian>(image.len() as u32)?;
        data.extend_from_slice(image);
        self.expect_ok(Cmd::Flash, &data, "flash")?;
        Ok(())
    }

    pub fn verify(&mut self, addr: u32, size: u32, checksum: u32) -> Result<()> {
        let mut data = Vec::with_capacity(12);
        data.write_u32::<LittleEndian>(addr)?;
        data.write_u32::<LittleEndian>(size)?;
        data.write_u32::<LittleEndian>(checksum)?;
        self.expect_ok(Cmd::Verify, &data, "verify")?;
        Ok(())
    }

    pub fn jump(&mut self, addr: u32) -> Result<()> {
        let mut data = Vec::with_capacity(4);
        data.write_u32::<LittleEndian>(addr)?;
        self.expect_ok(Cmd::Jump, &data, "jump")?;
        Ok(())
    }

    pub fn reboot(&mut self, mode: u8) -> Result<()> {
        self.expect_ok(Cmd::Reboot, &[mode], "reboot")?;
        Ok(())
    }

    pub fn read_sn(&mut self) -> Result<Vec<u8>> {
        self.expect_ok(Cmd::Sn, &[], "read_sn")
    }

    pub fn read_version(&mut self) -> Result<u32> {
        let rsp = self.expect_ok(Cmd::Version, &[], "read_version")?;
        if rsp.len() < 4 {
            return Err(LoaderError::Protocol("version response too short".into()));
        }
        Ok((&rsp[..4]).read_u32::<LittleEndian>()?)
    }

    /// Erase + flash in 512-byte chunks + verify + reboot(0).
    pub fn program_file(&mut self, addr: u32, path: &Path) -> Result<()> {
        self.program_file_with_progress(addr, path, |_, _| {})
    }

    /// Same as [`Self::program_file`], with a progress callback `(bytes_sent, total_bytes)`.
    pub fn program_file_with_progress<F>(
        &mut self,
        addr: u32,
        path: &Path,
        mut on_progress: F,
    ) -> Result<()>
    where
        F: FnMut(usize, usize),
    {
        let image = fs::read(path)?;
        let checksum = crc32fast::hash(&image);
        let size = image.len() as u32;
        let total = image.len();

        eprintln!(
            "Flashing {} ({} bytes, crc32=0x{checksum:08X}) at 0x{addr:08X}",
            path.display(),
            image.len()
        );

        self.erase(addr, size)?;
        on_progress(0, total);

        let mut offset = 0usize;
        let mut flash_addr = addr;
        while offset < image.len() {
            let end = (offset + FLASH_CHUNK_SIZE).min(image.len());
            let chunk = &image[offset..end];
            self.flash_chunk(flash_addr, chunk)?;
            offset = end;
            flash_addr = addr + offset as u32;
            on_progress(offset, total);
            eprintln!("send: {offset}");
        }

        self.verify(addr, size, checksum)?;
        self.reboot(0)?;
        eprintln!("Download files successfully");
        Ok(())
    }
}

pub fn list_ports() -> Result<Vec<String>> {
    let ports = serialport::available_ports()?;
    Ok(ports.into_iter().map(|p| p.port_name).collect())
}
