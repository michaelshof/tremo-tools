//! Cross-platform Tremo / ASR6601 programmer GUI (egui).

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui::{self, Color32, RichText, Sense, Vec2};
use tremo_tools::loader::{
    list_ports, TremoLoader, APP_FLASH_ADDR, DEFAULT_BAUD, DEFAULT_FLASH_ADDR,
};

const BAUD_CHOICES: &[u32] = &[921_600, 460_800, 230_400, 115_200, 57_600];
const SLOT_COUNT: usize = 6;
const ERASE_ALL_SIZE: u32 = 256 * 1024;

#[derive(Clone)]
struct FileSlot {
    enabled: bool,
    address: String,
    path: String,
}

impl Default for FileSlot {
    fn default() -> Self {
        Self {
            enabled: false,
            address: format!("0x{DEFAULT_FLASH_ADDR:08X}"),
            path: String::new(),
        }
    }
}

enum WorkerMsg {
    Log(String),
    Progress { done: usize, total: usize },
    Finished { ok: bool, message: String },
}

enum Job {
    Connect { port: String, baud: u32 },
    ReadSn { port: String, baud: u32 },
    Flash {
        port: String,
        baud: u32,
        files: Vec<(u32, PathBuf)>,
    },
    EraseAll { port: String, baud: u32 },
}

struct TremoApp {
    ports: Vec<String>,
    selected_port: String,
    baud: u32,
    slots: [FileSlot; SLOT_COUNT],
    log: String,
    progress: f32,
    busy: bool,
    status: String,
    rx: Receiver<WorkerMsg>,
    job_tx: Sender<Job>,
}

impl TremoApp {
    fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let (tx, rx) = mpsc::channel();
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        thread::spawn(move || worker_loop(job_rx, tx));

        let mut app = Self {
            ports: Vec::new(),
            selected_port: String::new(),
            baud: DEFAULT_BAUD,
            slots: std::array::from_fn(|i| {
                let mut s = FileSlot::default();
                if i == 0 {
                    s.enabled = true;
                }
                s
            }),
            log: String::new(),
            progress: 0.0,
            busy: false,
            status: "Ready".into(),
            rx,
            job_tx,
        };
        app.refresh_ports();
        app
    }

    fn refresh_ports(&mut self) {
        match list_ports() {
            Ok(ports) => {
                self.ports = ports;
                if self.selected_port.is_empty()
                    || !self.ports.iter().any(|p| p == &self.selected_port)
                {
                    self.selected_port = self
                        .ports
                        .iter()
                        .find(|p| {
                            let n = p.to_lowercase();
                            n.contains("usb") || n.contains("serial") || n.contains("uart")
                        })
                        .cloned()
                        .or_else(|| self.ports.first().cloned())
                        .unwrap_or_default();
                }
            }
            Err(e) => self.push_log(format!("Port scan failed: {e}")),
        }
    }

    fn push_log(&mut self, line: impl AsRef<str>) {
        let line = line.as_ref();
        if !self.log.is_empty() {
            self.log.push('\n');
        }
        self.log.push_str(line);
    }

    fn poll_worker(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                WorkerMsg::Log(s) => self.push_log(s),
                WorkerMsg::Progress { done, total } => {
                    self.progress = if total == 0 {
                        0.0
                    } else {
                        done as f32 / total as f32
                    };
                    self.status = format!("Downloading… {done}/{total}");
                }
                WorkerMsg::Finished { ok, message } => {
                    self.busy = false;
                    self.status = message.clone();
                    self.push_log(message);
                    if ok {
                        self.progress = 1.0;
                    }
                }
            }
            ctx.request_repaint();
        }
    }

    fn start_job(&mut self, job: Job) {
        if self.busy {
            return;
        }
        if self.selected_port.is_empty() {
            self.push_log("Select a serial port first");
            self.status = "No port selected".into();
            return;
        }
        self.busy = true;
        self.progress = 0.0;
        self.status = "Working…".into();
        let _ = self.job_tx.send(job);
    }

    fn collect_enabled_files(&self) -> Result<Vec<(u32, PathBuf)>, String> {
        let mut out = Vec::new();
        for (i, slot) in self.slots.iter().enumerate() {
            if !slot.enabled {
                continue;
            }
            if slot.path.trim().is_empty() {
                return Err(format!("Slot {}: enabled but no file selected", i + 1));
            }
            let addr = parse_u32(&slot.address)
                .map_err(|e| format!("Slot {}: bad address: {e}", i + 1))?;
            let path = PathBuf::from(slot.path.trim());
            if !path.is_file() {
                return Err(format!("Slot {}: file not found: {}", i + 1, path.display()));
            }
            out.push((addr, path));
        }
        if out.is_empty() {
            return Err("Enable at least one file slot".into());
        }
        if !out.iter().any(|(a, _)| *a == DEFAULT_FLASH_ADDR) {
            // Warn only — still allow (bootloader apps may use other layouts).
        }
        Ok(out)
    }
}

fn parse_u32(s: &str) -> Result<u32, String> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).map_err(|e| e.to_string())
    } else {
        t.parse::<u32>().map_err(|e| e.to_string())
    }
}

fn open_connected(port: &str, baud: u32) -> Result<TremoLoader, String> {
    let mut loader =
        TremoLoader::open(port, DEFAULT_BAUD, false).map_err(|e| format!("open {port}: {e}"))?;
    loader.connect(3).map_err(|e| e.to_string())?;
    loader.set_baudrate(baud).map_err(|e| e.to_string())?;
    Ok(loader)
}

fn worker_loop(jobs: Receiver<Job>, tx: Sender<WorkerMsg>) {
    while let Ok(job) = jobs.recv() {
        let result = match job {
            Job::Connect { port, baud } => match open_connected(&port, baud) {
                Ok(_) => {
                    let _ = tx.send(WorkerMsg::Log("Connected".into()));
                    Ok("Connected".into())
                }
                Err(e) => Err(e),
            },
            Job::ReadSn { port, baud } => match open_connected(&port, baud) {
                Ok(mut loader) => match loader.read_sn() {
                    Ok(sn) => {
                        let msg = format!("The SN is: {}", hex::encode(sn));
                        let _ = tx.send(WorkerMsg::Log(msg.clone()));
                        Ok(msg)
                    }
                    Err(e) => Err(e.to_string()),
                },
                Err(e) => Err(e),
            },
            Job::EraseAll { port, baud } => match open_connected(&port, baud) {
                Ok(mut loader) => {
                    let _ = tx.send(WorkerMsg::Log(format!(
                        "Erasing 0x{DEFAULT_FLASH_ADDR:08X} size={ERASE_ALL_SIZE}"
                    )));
                    match loader.erase(DEFAULT_FLASH_ADDR, ERASE_ALL_SIZE) {
                        Ok(()) => Ok("Erase successfully".into()),
                        Err(e) => Err(e.to_string()),
                    }
                }
                Err(e) => Err(e),
            },
            Job::Flash { port, baud, files } => match open_connected(&port, baud) {
                Ok(mut loader) => {
                    let mut ok = true;
                    let mut err = String::new();
                    for (addr, path) in files {
                        let _ = tx.send(WorkerMsg::Log(format!(
                            "Flashing {} @ 0x{addr:08X}",
                            path.display()
                        )));
                        let txp = tx.clone();
                        if let Err(e) = loader.program_file_with_progress(addr, &path, |done, total| {
                            let _ = txp.send(WorkerMsg::Progress { done, total });
                        }) {
                            ok = false;
                            err = e.to_string();
                            break;
                        }
                    }
                    if ok {
                        Ok("Download files successfully".into())
                    } else {
                        Err(err)
                    }
                }
                Err(e) => Err(e),
            },
        };

        match result {
            Ok(message) => {
                let _ = tx.send(WorkerMsg::Finished { ok: true, message });
            }
            Err(message) => {
                let _ = tx.send(WorkerMsg::Finished {
                    ok: false,
                    message: format!("Error: {message}"),
                });
            }
        }
    }
}

impl eframe::App for TremoApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker(ctx);

        egui::TopBottomPanel::top("title").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading(RichText::new("Tremo Programmer").strong());
                ui.label(
                    RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                        .color(Color32::from_rgb(120, 130, 140)),
                );
                ui.label(
                    RichText::new("ASR6601 / Tremo UART bootloader")
                        .color(Color32::from_rgb(120, 130, 140)),
                );
            });
            ui.add_space(4.0);
        });

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.add(
                egui::ProgressBar::new(self.progress)
                    .show_percentage()
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal(|ui| {
                ui.label(RichText::new(&self.status).monospace());
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_enabled_ui(!self.busy, |ui| {
                ui.group(|ui| {
                    ui.label(RichText::new("Serial").strong());
                    ui.horizontal(|ui| {
                        ui.label("Port");
                        egui::ComboBox::from_id_salt("port")
                            .selected_text(if self.selected_port.is_empty() {
                                "(none)"
                            } else {
                                &self.selected_port
                            })
                            .width(280.0)
                            .show_ui(ui, |ui| {
                                for p in &self.ports {
                                    ui.selectable_value(&mut self.selected_port, p.clone(), p);
                                }
                            });
                        if ui.button("Refresh").clicked() {
                            self.refresh_ports();
                        }

                        ui.label("Baud");
                        egui::ComboBox::from_id_salt("baud")
                            .selected_text(self.baud.to_string())
                            .show_ui(ui, |ui| {
                                for &b in BAUD_CHOICES {
                                    ui.selectable_value(&mut self.baud, b, b.to_string());
                                }
                            });
                    });
                });

                ui.add_space(8.0);

                ui.group(|ui| {
                    ui.label(RichText::new("Download files").strong());
                    ui.label(
                        RichText::new(format!(
                            "Addresses: 0x{DEFAULT_FLASH_ADDR:08X} = firmware with bootloader; \
0x{APP_FLASH_ADDR:08X} = working firmware without bootloader."
                        ))
                        .small()
                        .color(Color32::from_rgb(120, 130, 140)),
                    );

                    for (i, slot) in self.slots.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut slot.enabled, format!("{}", i + 1));
                            ui.label("Addr");
                            ui.add(
                                egui::TextEdit::singleline(&mut slot.address)
                                    .desired_width(110.0)
                                    .font(egui::TextStyle::Monospace),
                            );
                            ui.label("File");
                            ui.add(
                                egui::TextEdit::singleline(&mut slot.path)
                                    .desired_width(320.0)
                                    .hint_text("firmware.bin"),
                            );
                            if ui.button("…").clicked() {
                                if let Some(path) = rfd::FileDialog::new()
                                    .add_filter("binary", &["bin"])
                                    .add_filter("all", &["*"])
                                    .pick_file()
                                {
                                    slot.path = path.display().to_string();
                                    slot.enabled = true;
                                }
                            }
                        });
                    }
                });

                ui.add_space(10.0);

                ui.horizontal(|ui| {
                    let port = self.selected_port.clone();
                    let baud = self.baud;

                    if ui
                        .add_sized(Vec2::new(100.0, 32.0), egui::Button::new("Connect"))
                        .clicked()
                    {
                        self.start_job(Job::Connect {
                            port: port.clone(),
                            baud,
                        });
                    }
                    if ui
                        .add_sized(Vec2::new(100.0, 32.0), egui::Button::new("Read SN"))
                        .clicked()
                    {
                        self.start_job(Job::ReadSn {
                            port: port.clone(),
                            baud,
                        });
                    }
                    if ui
                        .add_sized(
                            Vec2::new(120.0, 32.0),
                            egui::Button::new(RichText::new("Start").strong()),
                        )
                        .clicked()
                    {
                        match self.collect_enabled_files() {
                            Ok(files) => self.start_job(Job::Flash {
                                port: port.clone(),
                                baud,
                                files,
                            }),
                            Err(e) => {
                                self.push_log(e.clone());
                                self.status = e;
                            }
                        }
                    }
                    if ui
                        .add_sized(Vec2::new(110.0, 32.0), egui::Button::new("Erase All"))
                        .on_hover_text(format!(
                            "Erase 0x{DEFAULT_FLASH_ADDR:08X}..+{ERASE_ALL_SIZE} bytes"
                        ))
                        .clicked()
                    {
                        self.start_job(Job::EraseAll { port, baud });
                    }
                });
            });

            ui.add_space(10.0);
            ui.label(RichText::new("Log").strong());
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .max_height(180.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.log)
                            .desired_width(f32::INFINITY)
                            .font(egui::TextStyle::Monospace)
                            .interactive(false),
                    );
                });

            ui.add_space(6.0);
            ui.label(
                RichText::new("Wiring: DTR→GPIO2, RTS→RESET, TX/RX crossed")
                    .small()
                    .color(Color32::from_rgb(120, 130, 140)),
            );

            // Keep UI alive while worker runs.
            if self.busy {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                ui.ctx().input(|i| {
                    let _ = i.pointer;
                });
                let _ = ui.allocate_response(Vec2::ZERO, Sense::hover());
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    let title = format!("Tremo Programmer v{}", env!("CARGO_PKG_VERSION"));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([720.0, 620.0])
            .with_min_inner_size([640.0, 520.0])
            .with_title(title.clone()),
        ..Default::default()
    };
    eframe::run_native(
        &title,
        options,
        Box::new(|cc| Ok(Box::new(TremoApp::new(cc)))),
    )
}
