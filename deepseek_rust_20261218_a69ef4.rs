use eframe::egui;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::Accessor;
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "src/importer.rs"]
mod importer;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum RepeatMode {
    Off,
    All,
    One,
}

impl RepeatMode {
    fn label(self) -> &'static str {
        match self {
            Self::Off => "Repetir: no",
            Self::All => "Repetir: lista",
            Self::One => "Repetir: pista",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum SortMode {
    Original,
    Title,
    Artist,
}

#[derive(Default, Serialize, Deserialize)]
struct PlayerState {
    playlist: Vec<PathBuf>,
    favorites: HashSet<PathBuf>,
    recent: Vec<PathBuf>,
    volume: f32,
    repeat_mode: Option<RepeatMode>,
    shuffle: bool,
    download_dir: Option<PathBuf>,
}

struct LlmdoReproChezuApp {
    playlist: Vec<PathBuf>,
    favorites: HashSet<PathBuf>,
    recent: Vec<PathBuf>,
    current_track: Option<usize>,
    sink: Option<Player>,
    stream_handle: Option<MixerDeviceSink>,
    volume: f32,
    position: Duration,
    duration: Duration,
    repeat_mode: RepeatMode,
    shuffle: bool,
    search: String,
    sort_mode: SortMode,
    drag_source: Option<usize>,
    drag_target: Option<usize>,
    import_url: String,
    is_importing: bool,
    import_status: String,
    import_receiver: Option<Receiver<importer::ImportMessage>>,
    import_current: usize,
    import_total: usize,
    import_track: String,
    download_dir: PathBuf,
    download_quality: usize,
    cancel_download: Option<Arc<AtomicBool>>,
    state_path: PathBuf,
    last_save: Instant,
}

impl Default for LlmdoReproChezuApp {
    fn default() -> Self {
        let state_path = PathBuf::from("./downloads/lark_player_state.json");
        let saved = load_state(&state_path).unwrap_or_default();
        let download_dir = saved
            .download_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("./downloads"));
        let repeat_mode = saved.repeat_mode.unwrap_or(RepeatMode::Off);
        let playlist = saved
            .playlist
            .into_iter()
            .filter(|path| path.exists())
            .collect();
        let favorites = saved
            .favorites
            .into_iter()
            .filter(|path| path.exists())
            .collect();
        let recent = saved
            .recent
            .into_iter()
            .filter(|path| path.exists())
            .take(20)
            .collect();

        Self {
            playlist,
            favorites,
            recent,
            current_track: None,
            sink: None,
            stream_handle: None,
            volume: saved.volume.clamp(0.0, 1.0),
            position: Duration::ZERO,
            duration: Duration::ZERO,
            repeat_mode,
            shuffle: saved.shuffle,
            search: String::new(),
            sort_mode: SortMode::Original,
            drag_source: None,
            drag_target: None,
            import_url: String::new(),
            is_importing: false,
            import_status: String::new(),
            import_receiver: None,
            import_current: 0,
            import_total: 0,
            import_track: String::new(),
            download_dir,
            download_quality: 5,
            cancel_download: None,
            state_path,
            last_save: Instant::now(),
        }
    }
}

impl LlmdoReproChezuApp {
    fn save_state(&self) {
        let state = PlayerState {
            playlist: self.playlist.clone(),
            favorites: self.favorites.clone(),
            recent: self.recent.clone(),
            volume: self.volume,
            repeat_mode: Some(self.repeat_mode),
            shuffle: self.shuffle,
            download_dir: Some(self.download_dir.clone()),
        };
        if let Some(parent) = self.state_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&state) {
            let _ = std::fs::write(&self.state_path, json);
        }
    }

    fn init_audio(&mut self) -> bool {
        if self.stream_handle.is_none() {
            match DeviceSinkBuilder::open_default_sink() {
                Ok(stream_handle) => {
                    let sink = Player::connect_new(stream_handle.mixer());
                    sink.set_volume(self.volume);
                    self.stream_handle = Some(stream_handle);
                    self.sink = Some(sink);
                }
                Err(error) => {
                    self.import_status = format!("Error de audio: {}", error);
                    return false;
                }
            }
        }
        self.sink.is_some()
    }

    fn play_track(&mut self, index: usize) {
        if index >= self.playlist.len() || !self.init_audio() {
            return;
        }
        let path = self.playlist[index].clone();
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) => {
                self.import_status = format!("No se pudo abrir el archivo: {}", error);
                return;
            }
        };
        let source = match Decoder::try_from(BufReader::new(file)) {
            Ok(source) => source,
            Err(error) => {
                self.import_status = format!("Formato de audio no compatible: {}", error);
                return;
            }
        };
        self.duration = source.total_duration().unwrap_or_else(|| read_duration(&path));

        if let Some(sink) = &self.sink {
            sink.stop();
            sink.append(source);
            sink.set_volume(self.volume);
        }
        self.current_track = Some(index);
        self.position = Duration::ZERO;
        if !self.recent.first().is_some_and(|first| first == &path) {
            self.recent.retain(|item| item != &path);
            self.recent.insert(0, path.clone());
            self.recent.truncate(20);
        }
        self.save_state();
    }

    fn toggle_play_pause(&mut self) {
        if self.current_track.is_none() && !self.playlist.is_empty() {
            self.play_track(0);
            return;
        }
        if let Some(sink) = &self.sink {
            if sink.is_paused() {
                sink.play();
            } else {
                sink.pause();
            }
        }
    }

    fn stop(&mut self) {
        if let Some(sink) = &self.sink {
            sink.stop();
        }
        self.current_track = None;
        self.position = Duration::ZERO;
        self.duration = Duration::ZERO;
        self.save_state();
    }

    fn next_track(&mut self) {
        if self.playlist.is_empty() {
            return;
        }
        let next = if self.shuffle {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos() as usize;
            let mut random_index = nanos % self.playlist.len();
            if self.current_track == Some(random_index) && self.playlist.len() > 1 {
                random_index = (random_index + 1) % self.playlist.len();
            }
            random_index
        } else if let Some(index) = self.current_track {
            if index + 1 < self.playlist.len() {
                index + 1
            } else {
                0
            }
        } else {
            0
        };
        self.play_track(next);
    }

    fn prev_track(&mut self) {
        if let Some(index) = self.current_track {
            if index > 0 {
                self.play_track(index - 1);
            } else {
                self.play_track(self.playlist.len().saturating_sub(1));
            }
        } else if !self.playlist.is_empty() {
            self.play_track(0);
        }
    }

    fn update_position(&mut self) {
        if let Some(sink) = &self.sink {
            self.position = sink.get_pos();
        }
    }

    fn open_files(&mut self) {
        if let Some(files) = rfd::FileDialog::new()
            .add_filter("Audio", &["mp3", "flac", "wav", "ogg", "m4a", "aac"])
            .pick_files()
        {
            for file in files {
                if !self.playlist.contains(&file) {
                    self.playlist.push(file);
                }
            }
            self.save_state();
        }
    }

    fn move_track(&mut self, from: usize, to: usize) {
        if from == to || from >= self.playlist.len() || to >= self.playlist.len() {
            return;
        }
        let track = self.playlist.remove(from);
        self.playlist.insert(to, track);
        if let Some(current) = self.current_track {
            if current == from {
                self.current_track = Some(to);
            } else if from < current && to >= current {
                self.current_track = Some(current - 1);
            } else if from > current && to <= current {
                self.current_track = Some(current + 1);
            }
        }
        self.save_state();
    }
}

fn load_state(path: &Path) -> Option<PlayerState> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn read_duration(path: &Path) -> Duration {
    Probe::open(path)
        .ok()
        .and_then(|probe| probe.read().ok())
        .map(|file| file.properties().duration())
        .unwrap_or(Duration::ZERO)
}

fn read_metadata(path: &Path) -> (String, String, String) {
    let fallback = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("Desconocido")
        .to_string();
    let Ok(file) = lofty::read_from_path(path) else {
        return (fallback, String::new(), String::new());
    };
    let Some(tag) = file.primary_tag() else {
        return (fallback, String::new(), String::new());
    };
    let title = tag.title().as_deref().map(str::to_string).unwrap_or(fallback);
    let artist = tag.artist().as_deref().map(str::to_string).unwrap_or_default();
    let album = tag.album().as_deref().map(str::to_string).unwrap_or_default();
    (title, artist, album)
}

fn format_duration(duration: Duration) -> String {
    if duration.is_zero() {
        return "--:--".to_string();
    }
    let seconds = duration.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

impl eframe::App for LlmdoReproChezuApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_position();

        if let Some(sink) = &self.sink {
            if !sink.is_paused() && sink.empty() {
                match self.repeat_mode {
                    RepeatMode::One => {
                        if let Some(index) = self.current_track {
                            self.play_track(index);
                        }
                    }
                    RepeatMode::All => self.next_track(),
                    RepeatMode::Off => {
                        if let Some(index) = self.current_track {
                            if index + 1 < self.playlist.len() {
                                self.next_track();
                            } else {
                                self.current_track = None;
                            }
                        }
                    }
                }
            }
        }

        if let Some(receiver) = &self.import_receiver {
            loop {
                match receiver.try_recv() {
                    Ok(importer::ImportMessage::Progress { current, total, track }) => {
                        self.import_current = current;
                        self.import_total = total;
                        self.import_track = track;
                        if total == 100 {
                            self.import_status = format!("Descargando audio: {}%", current);
                        } else {
                            self.import_status = format!("Descargando pista {} de {}", current, total);
                        }
                    }
                    Ok(importer::ImportMessage::Downloaded(path)) => {
                        if !self.playlist.contains(&path) {
                            self.playlist.push(path);
                        }
                    }
                    Ok(importer::ImportMessage::Complete(result)) => {
                        self.import_receiver = None;
                        self.is_importing = false;
                        self.cancel_download = None;
                        match result {
                            Ok(_) => {
                                self.import_status = "Descarga completada".to_string();
                                self.import_current = self.import_total;
                                self.save_state();
                            }
                            Err(error) => self.import_status = format!("Error: {}", error),
                        }
                        ctx.request_repaint();
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.import_receiver = None;
                        self.is_importing = false;
                        self.cancel_download = None;
                        self.import_status = "Error: importacion interrumpida".to_string();
                        break;
                    }
                }
            }
        }

        if self.last_save.elapsed() >= Duration::from_secs(5) {
            self.save_state();
            self.last_save = Instant::now();
        }

        ctx.request_repaint_after(Duration::from_millis(100));

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.visuals_mut().dark_mode = true;
            ui.heading("llmdo ReproChezu");
            ui.separator();

            ui.horizontal(|ui| {
                if ui.button("Abrir archivos").clicked() {
                    self.open_files();
                }
                if ui.button("Abrir carpeta").clicked() {
                    if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                        if let Ok(entries) = std::fs::read_dir(folder) {
                            for entry in entries.flatten() {
                                let path = entry.path();
                                if path.is_file()
                                    && path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| {
                                        matches!(ext.to_ascii_lowercase().as_str(), "mp3" | "flac" | "wav" | "ogg" | "m4a" | "aac")
                                    })
                                    && !self.playlist.contains(&path)
                                {
                                    self.playlist.push(path);
                                }
                            }
                            self.save_state();
                        }
                    }
                }
                ui.label("Buscar:");
                ui.add(egui::TextEdit::singleline(&mut self.search).desired_width(180.0));
            });

            ui.horizontal(|ui| {
                ui.label("Orden:");
                egui::ComboBox::from_id_salt("sort_mode")
                    .selected_text(match self.sort_mode {
                        SortMode::Original => "Original",
                        SortMode::Title => "Titulo",
                        SortMode::Artist => "Artista",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.sort_mode, SortMode::Original, "Original");
                        ui.selectable_value(&mut self.sort_mode, SortMode::Title, "Titulo");
                        ui.selectable_value(&mut self.sort_mode, SortMode::Artist, "Artista");
                    });
                if ui.button("Aleatorio").clicked() {
                    self.shuffle = !self.shuffle;
                    self.save_state();
                }
                if ui.add(egui::SelectableLabel::new(self.shuffle, "ON")).clicked() {
                    self.shuffle = !self.shuffle;
                    self.save_state();
                }
                if ui.button(self.repeat_mode.label()).clicked() {
                    self.repeat_mode = self.repeat_mode.next();
                    self.save_state();
                }
            });

            ui.separator();
            ui.label("Lista de reproduccion:");

            let mut indices: Vec<usize> = (0..self.playlist.len()).collect();
            if !self.search.trim().is_empty() {
                let needle = self.search.to_lowercase();
                indices.retain(|&index| {
                    let (title, artist, album) = read_metadata(&self.playlist[index]);
                    format!("{} {} {}", title, artist, album).to_lowercase().contains(&needle)
                });
            }
            if self.sort_mode != SortMode::Original {
                indices.sort_by(|&a, &b| {
                    let (at, aa, _) = read_metadata(&self.playlist[a]);
                    let (bt, ba, _) = read_metadata(&self.playlist[b]);
                    match self.sort_mode {
                        SortMode::Title => at.to_lowercase().cmp(&bt.to_lowercase()),
                        SortMode::Artist => aa.to_lowercase().cmp(&ba.to_lowercase()),
                        SortMode::Original => std::cmp::Ordering::Equal,
                    }
                });
            }

            let mut clicked_track: Option<usize> = None;
            let mut removed_track: Option<usize> = None;
            let mut toggle_favorite: Option<usize> = None;
            let mut move_from_to: Option<(usize, usize)> = None;

            egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                for &index in &indices {
                    let path = &self.playlist[index];
                    let (title, artist, album) = read_metadata(path);
                    let duration = read_duration(path);
                    let is_current = self.current_track == Some(index);
                    let is_favorite = self.favorites.contains(path);

                    ui.horizontal(|ui| {
                        let response = ui.selectable_label(is_current, if is_current { format!("▶ {}", title) } else { title.clone() });
                        if response.clicked() {
                            clicked_track = Some(index);
                        }
                        if response.drag_started() {
                            self.drag_source = Some(index);
                        }
                        if response.hovered() {
                            if let Some(from) = self.drag_source {
                                if from != index
                                    && ctx.input(|input| input.pointer.is_decidedly_dragging())
                                {
                                    self.drag_target = Some(index);
                                }
                            }
                        }
                        if ctx.input(|input| input.pointer.any_released()) {
                            if let (Some(from), Some(to)) = (self.drag_source, self.drag_target) {
                                move_from_to = Some((from, to));
                            }
                            self.drag_source = None;
                            self.drag_target = None;
                        }

                        ui.label(format_duration(duration));
                        if !artist.is_empty() {
                            ui.label(format!("· {}", artist));
                        }
                        if !album.is_empty() {
                            ui.label(format!("· {}", album));
                        }
                        if ui.small_button(if is_favorite { "★" } else { "☆" }).clicked() {
                            toggle_favorite = Some(index);
                        }
                        if ui.small_button("▲").clicked() && index > 0 {
                            move_from_to = Some((index, index - 1));
                        }
                        if ui.small_button("▼").clicked() && index + 1 < self.playlist.len() {
                            move_from_to = Some((index, index + 1));
                        }
                        if ui.small_button("X").clicked() {
                            removed_track = Some(index);
                        }
                    });
                }
            });

            if let Some(index) = clicked_track {
                self.play_track(index);
            }
            if let Some(index) = toggle_favorite {
                let path = self.playlist[index].clone();
                if self.favorites.contains(&path) {
                    self.favorites.remove(&path);
                } else {
                    self.favorites.insert(path);
                }
                self.save_state();
            }
            if let Some(index) = removed_track {
                let path = self.playlist.remove(index);
                self.favorites.remove(&path);
                self.recent.retain(|item| item != &path);
                if self.current_track == Some(index) {
                    self.stop();
                } else if let Some(current) = self.current_track {
                    if index < current {
                        self.current_track = Some(current - 1);
                    }
                }
                self.save_state();
            }
            if let Some((from, to)) = move_from_to {
                self.move_track(from, to);
            }

            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Anterior").clicked() {
                    self.prev_track();
                }
                let text = if self.sink.as_ref().is_some_and(|sink| sink.is_paused()) { "Play" } else { "Pause" };
                if ui.button(text).clicked() {
                    self.toggle_play_pause();
                }
                if ui.button("Stop").clicked() {
                    self.stop();
                }
                if ui.button("Siguiente").clicked() {
                    self.next_track();
                }
            });

            ui.horizontal(|ui| {
                ui.label("Progreso:");
                let mut progress = if self.duration.is_zero() {
                    0.0
                } else {
                    (self.position.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
                };
                if ui.add(egui::Slider::new(&mut progress, 0.0..=1.0).show_value(false)).changed()
                    && !self.duration.is_zero()
                {
                    if let Some(sink) = &self.sink {
                        let seek = Duration::from_secs_f32(self.duration.as_secs_f32() * progress);
                        let _ = sink.try_seek(seek);
                        self.position = seek;
                    }
                }
                ui.label(format!(
                    "{} / {}",
                    format_duration(self.position),
                    format_duration(self.duration)
                ));
            });

            ui.horizontal(|ui| {
                ui.label("Volumen:");
                if ui.add(egui::Slider::new(&mut self.volume, 0.0..=1.0).show_value(false)).changed() {
                    if let Some(sink) = &self.sink {
                        sink.set_volume(self.volume);
                    }
                    self.save_state();
                }
            });

            ui.separator();
            ui.label("Descargar desde URL:");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.import_url).hint_text("URL de video o audio").desired_width(300.0));
                egui::ComboBox::from_id_salt("download_quality")
                    .selected_text(match self.download_quality {
                        0 => "Alta",
                        5 => "Media",
                        _ => "Compacta",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.download_quality, 0, "Alta");
                        ui.selectable_value(&mut self.download_quality, 5, "Media");
                        ui.selectable_value(&mut self.download_quality, 9, "Compacta");
                    });
                if ui.button("Carpeta").clicked() {
                    if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                        self.download_dir = folder;
                        self.save_state();
                    }
                }
                if ui
                    .add_enabled(!self.is_importing && !self.import_url.trim().is_empty(), egui::Button::new("Descargar"))
                    .clicked()
                {
                    self.is_importing = true;
                    self.import_status = "Importando...".to_string();
                    self.import_current = 0;
                    self.import_total = 0;
                    self.import_track.clear();
                    let url = self.import_url.clone();
                    let output_dir = self.download_dir.clone();
                    let quality = self.download_quality.to_string();
                    let cancelled = Arc::new(AtomicBool::new(false));
                    self.cancel_download = Some(cancelled.clone());
                    let (sender, receiver) = mpsc::channel();
                    self.import_receiver = Some(receiver);
                    std::thread::spawn(move || {
                        let result = tokio::runtime::Runtime::new()
                            .map_err(|error| format!("No se pudo iniciar Tokio: {}", error))
                            .and_then(|runtime| {
                                runtime.block_on(importer::import_from_url(
                                    &url,
                                    &sender,
                                    &output_dir,
                                    &quality,
                                    cancelled,
                                ))
                            });
                        let _ = sender.send(importer::ImportMessage::Complete(result));
                    });
                }
                if self.is_importing && ui.button("Cancelar").clicked() {
                    if let Some(cancelled) = &self.cancel_download {
                        cancelled.store(true, Ordering::Relaxed);
                    }
                }
            });
            ui.label(format!("Salida: {}", self.download_dir.display()));
            if self.is_importing {
                ui.spinner();
                ui.label(if self.import_track.is_empty() {
                    "Preparando descarga..."
                } else {
                    &self.import_track
                });
            }
            if !self.import_status.is_empty() {
                ui.label(&self.import_status);
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([700.0, 620.0])
            .with_title("llmdo ReproChezu"),
        ..Default::default()
    };
    eframe::run_native(
        "llmdo ReproChezu",
        options,
        Box::new(|_cc| Ok(Box::new(LlmdoReproChezuApp::default()))),
    )
}
