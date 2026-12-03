//! Shared ASR6601 / Tremo bootloader library used by the `tremo-cli` and `tremo-gui` binaries.

pub mod loader;

pub use loader::{
    list_ports, LoaderError, TremoLoader, APP_FLASH_ADDR, DEFAULT_BAUD, DEFAULT_FLASH_ADDR,
    FLASH_CHUNK_SIZE,
};
