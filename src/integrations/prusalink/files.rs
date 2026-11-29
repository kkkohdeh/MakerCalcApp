use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE};
use reqwest::{Method, RequestBuilder, StatusCode, Url};
use serde::Deserialize;
use tokio::io::AsyncReadExt as _;
use tokio::sync::watch;
use tokio_util::io::ReaderStream;

use crate::shared::control::{ControlError, ControlResult, MachineAction, MachineCommand};
use crate::shared::gcode::{
    GcodeFacts, GcodeMaterialChannel, fill_missing, inspect_gcode_file_parts,
};
use crate::shared::machine::StorageVolume;
use crate::shared::printer::PrintStatus;
use crate::shared::thumbnail::{normalize_thumbnail_png, run_blocking_thumbnail_cpu};
use crate::shared::workspace::{
    DetailIo, DetailRequest, DetailState, FileDetails, FileUploadSupport, OperationState,
    PrintFileFormat, PrinterAction, PrinterFile, ReadResult, ReadStatus, ResourceId, Support,
    validate_file_upload,
};
use crate::state::{PrinterState, sanitize_message};

use super::{FileRefs, Info, ReadError, Session, Version, online_epoch};
use crate::i18n::t;

const STORAGE_REFRESH: Duration = Duration::from_secs(60);
const CATALOG_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_FILES: usize = 1024;
const MAX_FOLDERS: usize = 32;
const GCODE_SAMPLE_BYTES: usize = 96 * 1024;

#[derive(Deserialize)]
struct Storages {
    storage_list: Vec<Storage>,
}

#[derive(Deserialize)]
struct Storage {
    path: String,
    available: bool,
    read_only: Option<bool>,
    free_space: Option<u64>,
    total_space: Option<u64>,
}

impl Storage {
    fn root(&self) -> Option<(&str, ResourceId)> {
        if !self.available {
            return None;
        }
        match self.path.trim_matches('/') {
            "usb" => Some(("usb", ResourceId(1))),
            "local" => Some(("local", ResourceId(2))),
            "sdcard" => Some(("sdcard", ResourceId(3))),
            _ => None,
        }
    }

    fn volume(&self) -> Option<StorageVolume> {
        let (_, id) = self.root()?;
        Some(StorageVolume {
            id,
            total_bytes: self.total_space,
            free_bytes: self.free_space,
            used_bytes: self
                .total_space
                .zip(self.free_space)
                .and_then(|(total, free)| total.checked_sub(free)),
        })
    }
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    display_name: Option<String>,
    size: Option<u64>,
    m_timestamp: Option<f64>,
    #[serde(alias = "ro")]
    read_only: Option<bool>,
    refs: Option<FileRefs>,
    meta: Option<serde_json::Value>,
    #[serde(default)]
    children: Vec<Entry>,
}

impl Entry {
    fn metadata(&self) -> GcodeFacts {
        let mut analysis = GcodeFacts::default();
        let Some(meta) = self.meta.as_ref() else {
            return analysis;
        };
        let nonnegative = |key| {
            meta.get(key)
                .and_then(serde_json::Value::as_f64)
                .filter(|value| *value >= 0.0)
        };
        analysis.print.estimated_seconds = self.estimate();
        analysis.print.layer_height_mm = nonnegative("layer_height").filter(|value| *value > 0.0);
        analysis.print.nozzle_diameter_mm =
            nonnegative("nozzle_diameter").filter(|value| *value > 0.0);
        analysis.print.nozzle_temperature_c = nonnegative("temperature");
        analysis.print.bed_temperature_c = nonnegative("bed_temperature");
        analysis.filament.material = meta
            .get("filament_type")
            .and_then(serde_json::Value::as_str)
            .and_then(metadata_label);
        analysis.filament.weight_g = nonnegative("filament used [g]");
        analysis.filament.length_mm = nonnegative("filament used [mm]");

        let materials = meta
            .get("filament_type per tool")
            .and_then(serde_json::Value::as_array);
        let weights = meta
            .get("filament used [g] per tool")
            .and_then(serde_json::Value::as_array);
        let count = materials
            .map_or(0, Vec::len)
            .max(weights.map_or(0, Vec::len));
        if count <= 32 {
            analysis.material_channels = (0..count)
                .filter_map(|index| {
                    let material = materials
                        .and_then(|list| list.get(index))
                        .and_then(serde_json::Value::as_str)
                        .and_then(metadata_label);
                    let weight_g = weights
                        .and_then(|list| list.get(index))
                        .and_then(serde_json::Value::as_f64)
                        .filter(|value| *value >= 0.0);
                    (material.is_some() || weight_g.is_some()).then_some(GcodeMaterialChannel {
                        id: index as u32,
                        material,
                        color: None,
                        weight_g,
                    })
                })
                .collect();
        }
        analysis
    }

    fn matches_file(&self, file: &PrinterFile) -> bool {
        let name = self
            .display_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(&self.name);
        self.kind == "PRINT_FILE"
            && self.read_only != Some(true)
            && (file.size_bytes.is_some() || file.modified_at_unix_s.is_some())
            && file.size_bytes.is_none_or(|size| Some(size) == self.size)
            && file
                .modified_at_unix_s
                .is_none_or(|modified| Some(modified) == self.m_timestamp)
            && sanitize_message(name, 512) == file.display_name
    }

    fn estimate(&self) -> Option<f64> {
        self.meta
            .as_ref()?
            .get("estimated_print_time")?
            .as_f64()
            .filter(|value| value.is_finite() && *value >= 0.0)
    }
}

fn metadata_label(value: &str) -> Option<String> {
    let value = sanitize_message(value.trim(), 128);
    (!value.is_empty()).then_some(value)
}

pub(super) fn upload_formats(
    info: Option<&Info>,
    version: Option<&Version>,
    fdm: bool,
) -> Vec<PrintFileFormat> {
    if !version
        .and_then(|version| version.capabilities.as_ref())
        .is_some_and(|caps| caps.upload_by_put)
    {
        return Vec::new();
    }
    let Some(reported) = info.and_then(|info| info.project_extensions.as_ref()) else {
        return if fdm {
            PrintFileFormat::TEXT_GCODE.to_vec()
        } else {
            Vec::new()
        };
    };
    let mut formats = Vec::new();
    for extension in reported {
        if let Some(format) = PrintFileFormat::reported(extension)
            && !formats.contains(&format)
        {
            formats.push(format);
        }
    }
    formats
}

#[derive(Clone, PartialEq)]
struct UploadDestination {
    url: Url,
    formats: Vec<PrintFileFormat>,
}

#[derive(Clone, Default)]
pub(super) struct Destinations {
    epoch: Option<u64>,
    files: BTreeMap<ResourceId, Url>,
    upload: Option<UploadDestination>,
}

pub(super) async fn execute(
    session: Session,
    state: watch::Receiver<PrinterState>,
    detail: watch::Receiver<Arc<DetailState>>,
    access: watch::Receiver<Arc<Destinations>>,
    action: PrinterAction,
) -> OperationState {
    let kind = action.kind();
    let destinations = access.borrow().clone();
    let unavailable = || OperationState::Rejected {
        action: kind,
        message: t!("printers.prusalink.control_unavailable").into_owned(),
    };
    let current = || {
        let state = state.borrow();
        state.telemetry_ready
            && destinations.epoch == Some(state.connection_epoch)
            && state
                .age_ms(std::time::Instant::now())
                .is_some_and(|ms| ms <= 15_000)
    };
    if !current() {
        return unavailable();
    }
    let request: RequestBuilder = match action {
        PrinterAction::StartPrint { file_id, options } => {
            if !detail
                .borrow()
                .permits_start_from(state.borrow().telemetry.print_state)
                || options.bed_leveling
                || options.material_station
                || options.first_layer_inspection
                || options.flow_calibration
                || options.timelapse
                || !options.material_assignments.is_empty()
            {
                return unavailable();
            }
            let Some(url) = destinations.files.get(&file_id) else {
                return unavailable();
            };
            session
                .request_url(Method::POST, url.clone())
                .header(CONTENT_LENGTH, "0")
        }
        PrinterAction::UploadFile {
            source,
            destination,
        } => {
            let Some(upload) = destinations.upload.as_ref() else {
                return unavailable();
            };
            let name = destination.clone();
            let formats = upload.formats.clone();
            let source = match tokio::task::spawn_blocking(move || {
                validate_file_upload(&source, &name, &formats).map(|size| (source, size))
            })
            .await
            {
                Ok(Ok(file)) => file,
                _ => return unavailable(),
            };
            let Ok(file) = tokio::fs::File::open(source.0).await else {
                return unavailable();
            };
            if file
                .metadata()
                .await
                .ok()
                .is_none_or(|meta| !meta.is_file() || meta.len() != source.1)
            {
                return unavailable();
            }
            if access.borrow().upload.as_ref() != Some(upload) {
                return unavailable();
            }
            let mut url = upload.url.clone();
            let Ok(mut segments) = url.path_segments_mut() else {
                return unavailable();
            };
            segments.pop_if_empty().push(&destination);
            drop(segments);
            session
                .request_url(Method::PUT, url)
                .timeout(Duration::from_secs(240))
                .header(
                    CONTENT_TYPE,
                    match PrintFileFormat::for_name(&destination) {
                        Some(PrintFileFormat::Bgcode) => "application/gcode+binary",
                        _ => "text/x.gcode",
                    },
                )
                .header("Print-After-Upload", "?0")
                .header("Overwrite", "?0")
                .header(CONTENT_LENGTH, source.1)
                .body(reqwest::Body::wrap_stream(ReaderStream::new(
                    file.take(source.1),
                )))
        }
        _ => return unavailable(),
    };
    if !current() {
        return unavailable();
    }
    match session
        .send(request)
        .await
        .map(|response| response.status())
    {
        Ok(StatusCode::NO_CONTENT | StatusCode::OK | StatusCode::CREATED) => {
            OperationState::Accepted(kind)
        }
        Ok(code) if code.is_client_error() => OperationState::Rejected {
            action: kind,
            message: t!("printers.prusalink.control_rejected").into_owned(),
        },
        _ => OperationState::Unknown(kind),
    }
}

#[derive(Default)]
struct Catalog {
    paths: BTreeMap<ResourceId, (Url, PrinterFile)>,
    next_id: u64,
}

impl Catalog {
    async fn read(
        &mut self,
        session: &Session,
        storage: &[Storage],
    ) -> Result<ReadResult<Vec<PrinterFile>>, ReadError> {
        let mut folders = VecDeque::new();
        for storage in storage {
            if let Some((root, _)) = storage.root() {
                let mut url = session.base.clone();
                url.set_path(&format!("/api/v1/files/{root}/"));
                folders.push_back(url);
            }
        }
        let mut entries = Vec::new();
        let mut seen = BTreeSet::new();
        let mut limited = false;
        for _ in 0..MAX_FOLDERS {
            let Some(folder) = folders.pop_front() else {
                break;
            };
            let listing: Entry = session
                .json_at(folder.clone(), 1024 * 1024)
                .await?
                .ok_or(ReadError::Response)?;
            if listing.kind != "FOLDER" {
                return Err(ReadError::Response);
            }
            for entry in listing.children {
                if !valid_segment(&entry.name) {
                    limited = true;
                    continue;
                }
                let mut url = folder.clone();
                url.path_segments_mut()
                    .map_err(|_| ReadError::Response)?
                    .pop_if_empty()
                    .push(&entry.name);
                if !seen.insert(url.as_str().to_owned()) {
                    continue;
                }
                if entry.kind == "FOLDER" {
                    if folders.len() < MAX_FOLDERS {
                        url.path_segments_mut()
                            .map_err(|_| ReadError::Response)?
                            .push("");
                        folders.push_back(url);
                    } else {
                        limited = true;
                    }
                } else if entry.kind == "PRINT_FILE" && entries.len() < MAX_FILES {
                    let estimate = entry.estimate();
                    let name = entry
                        .display_name
                        .as_deref()
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or(&entry.name);
                    let display_name = sanitize_message(name, 512);
                    let reused = self.paths.iter().find_map(|(id, (previous, file))| {
                        (previous == &url
                            && file.display_name == display_name
                            && file.size_bytes == entry.size
                            && file.modified_at_unix_s == entry.m_timestamp)
                            .then_some(*id)
                    });
                    let id = if let Some(id) = reused {
                        id
                    } else {
                        self.next_id = self.next_id.checked_add(1).ok_or(ReadError::Response)?;
                        ResourceId(self.next_id)
                    };
                    entries.push((
                        id,
                        (
                            url,
                            PrinterFile {
                                id,
                                display_name,
                                size_bytes: entry.size,
                                modified_at_unix_s: entry.m_timestamp,
                                estimated_duration_s: estimate,
                                duration_read_status: if estimate.is_some() {
                                    ReadStatus::Ready
                                } else {
                                    ReadStatus::NotLoaded
                                },
                            },
                        ),
                    ));
                } else if entry.kind == "PRINT_FILE" {
                    limited = true;
                }
            }
        }
        limited |= !folders.is_empty();
        self.paths = entries.into_iter().collect();
        Ok(ReadResult {
            status: if limited {
                ReadStatus::Limited
            } else {
                ReadStatus::Ready
            },
            value: Some(self.paths.values().map(|(_, file)| file.clone()).collect()),
            error: None,
        })
    }
}

fn valid_segment(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && value.len() <= 512
        && !value.contains(['/', '\\'])
        && !value.chars().any(char::is_control)
}

async fn inspect(
    session: &Session,
    url: Url,
    file: &PrinterFile,
) -> Result<FileDetails, ReadError> {
    let entry: Entry = session
        .json_at(url.clone(), 128 * 1024)
        .await?
        .ok_or(ReadError::Response)?;
    let mut analysis = entry.metadata();
    let mut analysis_status = if entry.meta.is_some() {
        ReadStatus::Limited
    } else {
        ReadStatus::Unsupported
    };
    if file.display_name.rsplit_once('.').is_some_and(|(_, ext)| {
        ["gcode", "gco", "gc", "g"]
            .iter()
            .any(|kind| ext.eq_ignore_ascii_case(kind))
    }) && let Some(reference) = entry
        .refs
        .as_ref()
        .and_then(|refs| refs.download.as_deref())
    {
        match gcode_prefix(session, reference).await {
            Ok((bytes, limited)) => {
                let text = String::from_utf8_lossy(&bytes);
                let parsed = inspect_gcode_file_parts(&text, None).without_diagnostics();
                fill_missing(&mut analysis, parsed);
                analysis_status = if limited {
                    ReadStatus::Limited
                } else {
                    ReadStatus::Ready
                };
            }
            Err(_) if entry.meta.is_none() => analysis_status = ReadStatus::Error,
            Err(_) => {}
        }
    }
    let thumbnail = if let Some(path) = entry
        .refs
        .as_ref()
        .and_then(|refs| refs.thumbnail.as_deref())
    {
        match session.thumbnail_bytes(path).await {
            Ok(bytes) => run_blocking_thumbnail_cpu(move || normalize_thumbnail_png(&bytes))
                .await
                .ok()
                .flatten(),
            Err(_) => None,
        }
    } else {
        None
    };
    let can_delete = entry.matches_file(file) && writable_file(session, url).await;
    Ok(FileDetails {
        can_delete,
        size_bytes: entry.size.or(file.size_bytes),
        analysis,
        metadata_status: ReadStatus::Ready,
        analysis_status,
        thumbnail,
        ..Default::default()
    })
}

async fn gcode_prefix(session: &Session, reference: &str) -> Result<(Vec<u8>, bool), ReadError> {
    let url = session.resource_url(reference).ok_or(ReadError::Response)?;
    let path = url.path();
    if !(path.starts_with("/usb/")
        || ((path.starts_with("/api/files/local/") || path.starts_with("/api/v1/files/local/"))
            && path.ends_with("/raw")))
    {
        return Err(ReadError::Response);
    }
    let request = session.request_url(Method::GET, url);
    let mut response = session.send(request).await?;
    if response.status() != StatusCode::OK {
        return Err(ReadError::Response);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ReadError::Unreachable)? {
        let available = GCODE_SAMPLE_BYTES - bytes.len();
        if chunk.len() > available {
            bytes.extend_from_slice(&chunk[..available]);
            return Ok((bytes, true));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((bytes, false))
}

async fn writable_file(session: &Session, url: Url) -> bool {
    let response = session.send(session.request_url(Method::HEAD, url)).await;
    let Ok(response) = response else { return false };
    let headers = response.headers();
    let observed = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let explicitly_false = |text: &str| text.eq_ignore_ascii_case("false") || text == "?0";
    let printing = [
        observed("currently-printed"),
        observed("currently-printing"),
    ];
    response.status() == StatusCode::OK
        && observed("read-only").is_some_and(explicitly_false)
        && printing.iter().any(Option::is_some)
        && printing.into_iter().flatten().all(explicitly_false)
}

pub(super) async fn delete(
    session: &Session,
    command: MachineCommand,
    state: &watch::Sender<PrinterState>,
    detail: &watch::Sender<Arc<crate::shared::workspace::DetailState>>,
    active: &watch::Receiver<bool>,
    access: &watch::Receiver<Arc<Destinations>>,
) {
    let MachineAction::DeleteFile { file_id } = command.action else {
        return;
    };
    let permitted = || {
        let state = state.borrow();
        !command.reply.is_closed()
            && super::controls::live_intent(&state, command.connection_epoch, command.submitted_at)
            && state.telemetry.print_state == PrintStatus::Idle
            && command.permits(&state, *active.borrow())
    };
    let target = || {
        let destinations = access.borrow();
        if destinations.epoch != Some(command.connection_epoch) {
            return None;
        }
        let detail = detail.borrow();
        if !detail.live || detail.files.status != ReadStatus::Ready {
            return None;
        }
        let inspected = detail
            .file_details
            .get(&file_id)
            .filter(|result| result.status == ReadStatus::Ready)?
            .value
            .as_ref()
            .filter(|file| file.can_delete)?;
        let mut file = detail
            .files
            .value
            .as_ref()?
            .iter()
            .find(|file| file.id == file_id)?
            .clone();
        file.size_bytes = inspected.size_bytes.or(file.size_bytes);
        Some((destinations.files.get(&file_id)?.clone(), file))
    };
    let outcome = async {
        if !permitted() {
            return ControlResult::Rejected(ControlError::InvalidState);
        }
        let Some((url, file)) = target() else {
            return ControlResult::Rejected(ControlError::StaleResource);
        };
        let current = session.json_at::<Entry>(url.clone(), 128 * 1024).await;
        if !matches!(current, Ok(Some(entry)) if entry.matches_file(&file))
            || !writable_file(session, url.clone()).await
            || !permitted()
            || target().is_none_or(|(latest, selected)| {
                latest != url
                    || selected.size_bytes != file.size_bytes
                    || selected.modified_at_unix_s != file.modified_at_unix_s
            })
        {
            return ControlResult::Rejected(ControlError::StaleResource);
        }
        match session
            .send(
                session
                    .request_url(Method::DELETE, url)
                    .header("Force", "?0"),
            )
            .await
            .map(|response| response.status())
        {
            Ok(StatusCode::NO_CONTENT | StatusCode::OK) => ControlResult::Accepted,
            Ok(code) if code.is_client_error() => {
                ControlResult::Rejected(ControlError::PrinterRejected)
            }
            _ => ControlResult::Unknown,
        }
    }
    .await;
    let _ = command.reply.send(outcome);
}

fn publish(detail: &DetailIo, update: impl FnOnce(&mut crate::shared::workspace::DetailState)) {
    detail.state.send_modify(|state| {
        let state = Arc::make_mut(state);
        state.revision = state.revision.saturating_add(1);
        update(state);
    });
}

fn read_error<T>(error: ReadError) -> ReadResult<T> {
    ReadResult {
        status: ReadStatus::Error,
        value: None,
        error: Some(error.message()),
    }
}

fn publish_upload(
    session: &Session,
    storage: &[Storage],
    formats: &[PrintFileFormat],
    access: &watch::Sender<Arc<Destinations>>,
    detail: &DetailIo,
) {
    let upload = storage
        .iter()
        .filter(|storage| storage.read_only == Some(false))
        .find_map(Storage::root)
        .filter(|_| !formats.is_empty())
        .map(|(root, _)| {
            let mut url = session.base.clone();
            url.set_path(&format!("/api/v1/files/{root}/"));
            UploadDestination {
                url,
                formats: formats.to_vec(),
            }
        });
    access.send_modify(|access| Arc::make_mut(access).upload = upload.clone());
    let support = upload.map_or(FileUploadSupport::Unavailable, |upload| {
        FileUploadSupport::Available(upload.formats)
    });
    if detail.state.borrow().capabilities.upload_files != support {
        publish(detail, |state| state.capabilities.upload_files = support);
    }
}

pub(super) async fn run(
    session: Session,
    mut state: watch::Receiver<PrinterState>,
    mut detail: DetailIo,
    mut shutdown: watch::Receiver<bool>,
    access: watch::Sender<Arc<Destinations>>,
    mut formats: watch::Receiver<Option<(u64, Vec<PrintFileFormat>)>>,
    mut operation: watch::Receiver<OperationState>,
) {
    let mut catalog = Catalog::default();
    let mut epoch = None;
    let mut storage = Vec::new();
    let mut refresh = tokio::time::Instant::now();
    while !*shutdown.borrow() {
        let now_online = online_epoch(&state);
        if epoch != now_online {
            epoch = now_online;
            refresh = tokio::time::Instant::now();
            storage.clear();
            catalog.paths.clear();
            access.send_replace(Arc::new(Destinations {
                epoch,
                ..Default::default()
            }));
            publish(&detail, |state| {
                state.capabilities.files = Support::Unknown;
                state.capabilities.upload_files = FileUploadSupport::Unavailable;
                state.capabilities.start_print = Support::Unavailable;
                state.storage = ReadResult::default();
                state.files = ReadResult::default();
                state.file_details.clear();
            });
        }
        let request = tokio::select! {
            _ = shutdown.changed() => break,
            changed = state.changed() => { if changed.is_err() { break; } continue; }
            changed = formats.changed() => {
                if changed.is_err() { break; }
                if epoch == online_epoch(&state) {
                    let policy = formats.borrow_and_update();
                    let supported = policy.as_ref().filter(|(id, _)| Some(*id) == epoch)
                        .map_or(&[][..], |(_, formats)| formats.as_slice());
                    publish_upload(&session, &storage, supported, &access, &detail);
                }
                continue;
            }
            () = tokio::time::sleep_until(refresh), if epoch.is_some() => {
                let result = tokio::select! {
                    _ = shutdown.changed() => break,
                    result = session.get::<Storages>("/api/v1/storage") => result,
                };
                if epoch == online_epoch(&state) {
                    let summary = match result {
                        Ok(Some(result)) => {
                            storage = result.storage_list;
                            ReadResult { status: ReadStatus::Ready, value: Some(storage.iter().filter_map(Storage::volume).collect()), error: None }
                        }
                        Ok(None) => read_error(ReadError::Response),
                        Err(error) => read_error(error),
                    };
                    if summary.value.is_none() { storage.clear(); }
                    let policy = formats.borrow();
                    let supported = policy.as_ref().filter(|(id, _)| Some(*id) == epoch)
                        .map_or(&[][..], |(_, formats)| formats.as_slice());
                    publish_upload(&session, &storage, supported, &access, &detail);
                    publish(&detail, |state| state.storage = summary);
                }
                refresh = tokio::time::Instant::now() + STORAGE_REFRESH;
                continue;
            }
            request = detail.requests.recv() => {
                let Some(request) = request else { break };
                request
            }
            updated = operation.changed() => {
                if updated.is_err() { break; }
                if matches!(*operation.borrow_and_update(), OperationState::Accepted(crate::shared::workspace::PrinterActionKind::UploadFile)) {
                    DetailRequest::ListFiles
                } else {
                    continue;
                }
            }
        };
        if epoch.is_none() {
            continue;
        }
        match request {
            DetailRequest::ListFiles => {
                let read = async {
                    storage = session
                        .get::<Storages>("/api/v1/storage")
                        .await?
                        .ok_or(ReadError::Response)?
                        .storage_list;
                    catalog.read(&session, &storage).await
                };
                publish(&detail, |state| state.files.status = ReadStatus::Loading);
                let result = tokio::select! {
                    _ = shutdown.changed() => break,
                    result = tokio::time::timeout(CATALOG_TIMEOUT, read) => result,
                };
                if epoch == online_epoch(&state) {
                    let result = result
                        .unwrap_or(Err(ReadError::Unreachable))
                        .unwrap_or_else(read_error);
                    let valid = result.value.is_some();
                    let paths = if valid {
                        catalog
                            .paths
                            .iter()
                            .map(|(id, (url, _))| (*id, url.clone()))
                            .collect()
                    } else {
                        BTreeMap::new()
                    };
                    access.send_modify(|access| Arc::make_mut(access).files = paths);
                    publish(&detail, |state| {
                        if valid {
                            state.capabilities.files = Support::Available;
                        }
                        state.capabilities.start_print = if valid {
                            Support::Available
                        } else {
                            Support::Unavailable
                        };
                        state.files = result;
                        state
                            .file_details
                            .retain(|id, _| catalog.paths.contains_key(id));
                    });
                }
            }
            DetailRequest::InspectFile(id) => {
                let Some((url, file)) = catalog.paths.get(&id) else {
                    continue;
                };
                publish(&detail, |state| {
                    state.file_details.retain(|key, _| *key == id);
                    state.file_details.insert(
                        id,
                        ReadResult {
                            status: ReadStatus::Loading,
                            ..Default::default()
                        },
                    );
                });
                let result = tokio::select! {
                    _ = shutdown.changed() => break,
                    result = inspect(&session, url.clone(), file) => result,
                };
                if epoch == online_epoch(&state) {
                    let result = result
                        .map(|file| ReadResult {
                            status: ReadStatus::Ready,
                            value: Some(file),
                            error: None,
                        })
                        .unwrap_or_else(read_error);
                    publish(&detail, |state| {
                        state.file_details.insert(id, result);
                    });
                }
            }
            _ => {}
        }
    }
}
