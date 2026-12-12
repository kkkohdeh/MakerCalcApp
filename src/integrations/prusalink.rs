use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::header::{ACCEPT, HeaderValue};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, Url};
use serde::{Deserialize, de::DeserializeOwned};
use tokio::sync::watch;

use crate::i18n::t;
use crate::shared::machine::{
    FileTransferReadings, MachineActivity, MotionSettings, MotionSource, SoftwareRole,
    SoftwareVersion,
};
use crate::shared::printer::{PrintStatus, PrinterObservation};
use crate::shared::telemetry::{
    BedTelemetry, ElementId, NozzleTelemetry, PartCoolingFanTelemetry, PrinterAlert,
};
use crate::shared::thumbnail::{
    self, NormalizedThumbnail, ThumbnailError, ThumbnailIo, ThumbnailResourceKey,
};
use crate::shared::workspace::{
    CameraIo, DetailIo, Device, DeviceKind, HeaterKind, OperationIo, OperationState, PrinterAction,
    PrinterControls, ResourceId, Support,
};
use crate::state::{LanConnection, PrinterState};

mod camera;
mod controls;
mod digest;
mod files;

const POLL: Duration = Duration::from_secs(2);
const INFO_INTERVAL: Duration = Duration::from_secs(60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_IMAGE_BYTES: usize = 1024 * 1024;

#[derive(Deserialize)]
struct Status {
    printer: Printer,
    job: Option<Job>,
    transfer: Option<Transfer>,
}

#[derive(Deserialize)]
struct Transfer {
    id: Option<u64>,
    progress: Option<f64>,
    time_transferring: Option<f64>,
    #[serde(alias = "transferred")]
    data_transferred: Option<u64>,
}

#[derive(Deserialize)]
struct Printer {
    state: String,
    temp_nozzle: Option<f64>,
    target_nozzle: Option<f64>,
    temp_bed: Option<f64>,
    target_bed: Option<f64>,
    fan_print: Option<f64>,
    fan_hotend: Option<f64>,
    axis_x: Option<f64>,
    axis_y: Option<f64>,
    axis_z: Option<f64>,
    speed: Option<f64>,
    flow: Option<f64>,
    temp_ambient: Option<f64>,
    temp_cpu: Option<f64>,
}

struct PollResult {
    observation: PrinterObservation,
    job_id: Option<u64>,
    devices: Vec<Device>,
    activity: Option<MachineActivity>,
    file_transfer: Option<FileTransferReadings>,
    filament_change_in_s: Option<f64>,
    remaining_estimate_uncertain: Option<bool>,
}

impl Printer {
    fn idle_heater(&self, heater: HeaterKind) -> bool {
        let reported = match heater {
            HeaterKind::Nozzle => self.temp_nozzle.zip(self.target_nozzle),
            HeaterKind::Bed => self.temp_bed.zip(self.target_bed),
        };
        reported.is_some()
            && (self.state.eq_ignore_ascii_case("IDLE") || self.state.eq_ignore_ascii_case("READY"))
    }

    fn detail_devices(&self) -> Vec<Device> {
        let mut devices = Vec::new();
        if let Some(rpm) = self.fan_hotend.filter(|rpm| *rpm >= 0.0) {
            let mut fan = Device::new(
                ResourceId(1),
                DeviceKind::Fan,
                t!("printers.prusalink.hotend_fan").into_owned(),
            );
            fan.telemetry_id = Some(ElementId(1));
            fan.rpm = Some(rpm);
            devices.push(fan);
        }
        let work_position_mm = self
            .axis_x
            .zip(self.axis_y)
            .zip(self.axis_z)
            .map(|((x, y), z)| [x, y, z]);
        let axes = [self.axis_x, self.axis_y, self.axis_z];
        let work_position_axes_mm =
            (work_position_mm.is_none() && axes.iter().any(Option::is_some)).then_some(axes);
        let speed_override_pct = self.speed.filter(|speed| *speed >= 0.0);
        // Buddy sends zero flow when no tool is selected.
        let flow_override_pct = self.flow.filter(|flow| *flow > 0.0);
        if work_position_mm.is_some()
            || work_position_axes_mm.is_some()
            || speed_override_pct.is_some()
            || flow_override_pct.is_some()
        {
            let mut motion = Device::new(ResourceId(2), DeviceKind::MotionSettings, String::new());
            motion.motion_source = Some(MotionSource::CommandInterpreter);
            motion.position_mm = work_position_mm;
            motion.readings.motion = Some(MotionSettings {
                work_position_mm,
                work_position_axes_mm,
                speed_override_pct,
                flow_override_pct,
                ..Default::default()
            });
            devices.push(motion);
        }
        let sensors = [
            (
                4,
                self.temp_ambient,
                t!("printers.prusalink.ambient_sensor"),
            ),
            (5, self.temp_cpu, t!("printers.prusalink.cpu_sensor")),
        ];
        for (id, temperature, label) in sensors {
            if let Some(temperature) = temperature {
                let mut sensor = Device::new(
                    ResourceId(id),
                    DeviceKind::TemperatureSensor,
                    label.into_owned(),
                );
                sensor.telemetry_id = Some(ElementId(id as u32));
                sensor.temperature_c = Some(temperature);
                devices.push(sensor);
            }
        }
        devices
    }
}

#[derive(Deserialize)]
struct Info {
    project_extensions: Option<Vec<String>>,
    mmu: Option<bool>,
    name: Option<String>,
    location: Option<String>,
    nozzle_diameter: Option<f64>,
}

#[derive(Deserialize)]
struct Version {
    text: Option<String>,
    firmware: Option<String>,
    server: Option<String>,
    original: Option<String>,
    sdk: Option<String>,
    capabilities: Option<VersionCapabilities>,
}

#[derive(Deserialize)]
struct VersionCapabilities {
    #[serde(default, rename = "upload-by-put")]
    upload_by_put: bool,
}

fn reported_label(value: Option<String>) -> Option<String> {
    value
        .map(|value| crate::state::sanitize_message(value.trim(), 128))
        .filter(|value| !value.is_empty() && value != "?")
}

#[derive(Deserialize)]
struct Job {
    id: Option<u64>,
    progress: Option<f64>,
    time_printing: Option<f64>,
    time_remaining: Option<f64>,
    filament_change_in: Option<f64>,
    current_layer: Option<u32>,
}

#[derive(Deserialize)]
struct JobDetail {
    id: u64,
    file: Option<JobFile>,
    inaccurate_estimates: Option<bool>,
}

#[derive(Deserialize)]
struct JobFile {
    display_name: Option<String>,
    name: Option<String>,
    refs: Option<FileRefs>,
}

#[derive(Deserialize)]
struct FileRefs {
    download: Option<String>,
    thumbnail: Option<String>,
}

#[derive(Clone, Copy)]
enum ReadError {
    Credentials,
    Unreachable,
    Response,
    Unsupported,
}

impl ReadError {
    fn connection(self) -> LanConnection {
        match self {
            Self::Credentials => LanConnection::NeedsCredentials,
            Self::Unreachable => LanConnection::Disconnected,
            Self::Response | Self::Unsupported => LanConnection::Incompatible,
        }
    }

    fn message(self) -> String {
        match self {
            Self::Credentials => t!("printers.prusalink.credentials").into_owned(),
            Self::Unreachable => t!("printers.prusalink.unreachable").into_owned(),
            Self::Response | Self::Unsupported => {
                t!("printers.prusalink.invalid_response").into_owned()
            }
        }
    }
}

#[derive(Clone)]
struct Session {
    base: Url,
    client: Client,
    auth: Authentication,
}

#[derive(Clone)]
enum Authentication {
    ApiKey(HeaderValue),
    Digest(Arc<digest::Digest>),
}

impl Session {
    fn new(host: &str, port: u16, key: Option<String>) -> Result<Self, ReadError> {
        let key = key
            .filter(|key| !key.is_empty())
            .ok_or(ReadError::Credentials)?;
        let auth =
            if let Some((username, password)) = crate::config::prusalink_digest_credentials(&key) {
                Authentication::Digest(Arc::new(digest::Digest::new(username, password)))
            } else {
                let mut header = HeaderValue::from_str(&key).map_err(|_| ReadError::Credentials)?;
                header.set_sensitive(true);
                Authentication::ApiKey(header)
            };
        let mut base = Url::parse(&format!("http://{host}/")).map_err(|_| ReadError::Response)?;
        base.set_port(Some(port)).map_err(|_| ReadError::Response)?;
        let client = Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| ReadError::Unreachable)?;
        Ok(Self { base, client, auth })
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let mut url = self.base.clone();
        url.set_path(path);
        self.request_url(method, url)
    }

    fn request_url(&self, method: Method, url: Url) -> RequestBuilder {
        self.client.request(method, url)
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response, ReadError> {
        let mut request = request.build().map_err(|_| ReadError::Response)?;
        if request.url().origin() != self.base.origin() {
            return Err(ReadError::Response);
        }
        match &self.auth {
            Authentication::ApiKey(key) => {
                request.headers_mut().insert("X-Api-Key", key.clone());
                self.client
                    .execute(request)
                    .await
                    .map_err(|_| ReadError::Unreachable)
            }
            Authentication::Digest(digest) => digest.send(&self.client, request).await,
        }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<Option<T>, ReadError> {
        let mut url = self.base.clone();
        url.set_path(path);
        self.json_at(url, 64 * 1024).await
    }

    async fn json_at<T: DeserializeOwned>(
        &self,
        url: Url,
        limit: usize,
    ) -> Result<Option<T>, ReadError> {
        let request = self
            .request_url(Method::GET, url)
            .header(ACCEPT, "application/json");
        let mut response = self.send(request).await?;
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(ReadError::Credentials),
            StatusCode::NO_CONTENT => Ok(None),
            StatusCode::NOT_FOUND
            | StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::NOT_IMPLEMENTED => Err(ReadError::Unsupported),
            StatusCode::OK => {
                if response
                    .content_length()
                    .is_some_and(|len| len > limit as u64)
                {
                    return Err(ReadError::Response);
                }
                let mut body = Vec::new();
                while let Some(chunk) =
                    response.chunk().await.map_err(|_| ReadError::Unreachable)?
                {
                    if chunk.len() > limit - body.len() {
                        return Err(ReadError::Response);
                    }
                    body.extend_from_slice(&chunk);
                }
                serde_json::from_slice(&body)
                    .map(Some)
                    .map_err(|_| ReadError::Response)
            }
            code if code.is_server_error() => Err(ReadError::Unreachable),
            _ => Err(ReadError::Response),
        }
    }

    async fn poll(&self) -> Result<PollResult, ReadError> {
        let status = self
            .get::<Status>("/api/v1/status")
            .await?
            .ok_or(ReadError::Response)?;
        let job_id = status.job.as_ref().and_then(|job| job.id);
        let job_detail = if let Some(id) = job_id {
            match self.get::<JobDetail>("/api/v1/job").await {
                Ok(Some(detail)) if detail.id == id => Some(detail),
                Err(ReadError::Credentials) => return Err(ReadError::Credentials),
                _ => None,
            }
        } else {
            None
        };
        let remaining_s = status
            .job
            .as_ref()
            .and_then(|job| job.time_remaining)
            .filter(|seconds| *seconds >= 0.0);
        let remaining_estimate_uncertain = remaining_s.and(
            job_detail
                .as_ref()
                .and_then(|detail| detail.inaccurate_estimates),
        );
        let filename = job_detail.and_then(|detail| detail.file).and_then(|file| {
            file.display_name
                .filter(|name| !name.trim().is_empty())
                .or(file.name)
        });
        let printer = status.printer;
        let state = match printer.state.to_ascii_uppercase().as_str() {
            "IDLE" | "READY" | "SELECTED" => PrintStatus::Idle,
            "PRINTING" => PrintStatus::Printing,
            "PAUSED" => PrintStatus::Paused,
            "FINISHED" => PrintStatus::Completed,
            "STOPPED" => PrintStatus::Cancelled,
            "ERROR" => PrintStatus::Error,
            _ => PrintStatus::Unknown,
        };
        let nozzles = if printer.temp_nozzle.is_some() || printer.target_nozzle.is_some() {
            vec![NozzleTelemetry {
                id: ElementId(1),
                is_active: true,
                nozzle_temp_c: printer.temp_nozzle,
                nozzle_target_temp_c: printer.target_nozzle,
            }]
        } else {
            Vec::new()
        };
        let beds = if printer.temp_bed.is_some() || printer.target_bed.is_some() {
            vec![BedTelemetry {
                id: ElementId(1),
                bed_temp_c: printer.temp_bed,
                bed_target_temp_c: printer.target_bed,
            }]
        } else {
            Vec::new()
        };
        let part_cooling_fans = printer
            .fan_print
            .filter(|rpm| *rpm >= 0.0)
            .map(|rpm| PartCoolingFanTelemetry {
                id: ElementId(1),
                power_pct: None,
                rpm: Some(rpm),
            })
            .into_iter()
            .collect();
        let devices = printer.detail_devices();
        let layer_current = status.job.as_ref().and_then(|job| job.current_layer);
        let filament_change_in_s = status
            .job
            .as_ref()
            .and_then(|job| job.filament_change_in)
            .filter(|seconds| *seconds >= 0.0);
        let file_transfer = status
            .transfer
            .filter(|transfer| transfer.id.is_some())
            .map(|transfer| FileTransferReadings {
                progress_pct: transfer.progress.filter(|pct| (0.0..=100.0).contains(pct)),
                elapsed_s: transfer.time_transferring.filter(|seconds| *seconds >= 0.0),
                transferred_bytes: transfer.data_transferred,
            });
        let needs_attention = printer.state.eq_ignore_ascii_case("ATTENTION");
        let alerts = needs_attention.then(|| {
            let mut alert = PrinterAlert::new(
                "needs_attention",
                t!("printers.prusalink.needs_attention").into_owned(),
            );
            alert.id = Some(ElementId(3));
            vec![alert]
        });
        Ok(PollResult {
            observation: PrinterObservation {
                status: Some(state),
                layer_current,
                alerts,
                filename,
                progress_pct: status.job.as_ref().and_then(|job| job.progress),
                elapsed_s: status.job.as_ref().and_then(|job| job.time_printing),
                remaining_s,
                nozzles,
                beds,
                part_cooling_fans,
                speed_override_pct: printer.speed.filter(|speed| *speed >= 0.0),
                ..Default::default()
            },
            job_id,
            devices,
            file_transfer,
            filament_change_in_s,
            remaining_estimate_uncertain,
            activity: printer
                .state
                .eq_ignore_ascii_case("BUSY")
                .then_some(MachineActivity::Busy),
        })
    }

    async fn fetch_thumbnail(
        &self,
        key: ThumbnailResourceKey,
        state: &watch::Receiver<PrinterState>,
    ) -> Result<NormalizedThumbnail, ThumbnailError> {
        let job_id = state
            .borrow()
            .observed_job_id()
            .ok_or(ThumbnailError::NotFound)?;
        let detail = self
            .get::<JobDetail>("/api/v1/job")
            .await
            .map_err(|_| ThumbnailError::Unavailable)?
            .ok_or(ThumbnailError::NotFound)?;
        if detail.id != job_id {
            return Err(ThumbnailError::JobChanged);
        }
        let path = detail
            .file
            .and_then(|file| file.refs)
            .and_then(|refs| refs.thumbnail)
            .ok_or(ThumbnailError::NotFound)?;
        let bytes = self.thumbnail_bytes(&path).await?;
        let (png_bytes, width, height) = thumbnail::run_blocking_thumbnail_cpu(move || {
            thumbnail::normalize_thumbnail_image(&bytes)
        })
        .await?
        .ok_or(ThumbnailError::NotFound)?;
        Ok(NormalizedThumbnail {
            key,
            png_bytes,
            width,
            height,
        })
    }

    fn resource_url(&self, reference: &str) -> Option<Url> {
        let url = if reference.starts_with('/') && !reference.starts_with("//") {
            self.base.join(reference).ok()?
        } else {
            Url::parse(reference).ok()?
        };
        (url.origin() == self.base.origin()
            && url.username().is_empty()
            && url.password().is_none())
        .then_some(url)
    }

    async fn thumbnail_bytes(&self, path: &str) -> Result<Vec<u8>, ThumbnailError> {
        let url = self.resource_url(path).ok_or(ThumbnailError::Unavailable)?;
        if !(url.path().starts_with("/thumb/") || url.path().starts_with("/api/thumbnails/")) {
            return Err(ThumbnailError::Unavailable);
        }
        let request = self.request_url(Method::GET, url);
        let mut response = self
            .send(request)
            .await
            .map_err(|_| ThumbnailError::Unavailable)?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NO_CONTENT | StatusCode::NOT_FOUND => return Err(ThumbnailError::NotFound),
            _ => return Err(ThumbnailError::Unavailable),
        }
        if response
            .content_length()
            .is_some_and(|len| len > MAX_IMAGE_BYTES as u64)
        {
            return Err(ThumbnailError::Oversized);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| ThumbnailError::Unavailable)?
        {
            if chunk.len() > MAX_IMAGE_BYTES - bytes.len() {
                return Err(ThumbnailError::Oversized);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_driver(
    host: String,
    port: u16,
    key: Option<String>,
    state: watch::Sender<PrinterState>,
    mut shutdown: watch::Receiver<bool>,
    detail: DetailIo,
    operation: OperationIo,
    thumbnail_io: ThumbnailIo,
    camera_io: CameraIo,
) {
    let OperationIo {
        mut actions,
        state: operation,
        mut machine_actions,
    } = operation;
    let session = match Session::new(&host, port, key) {
        Ok(session) => session,
        Err(error) => {
            publish_error(&state, error);
            return;
        }
    };
    let thumbnail_session = session.clone();
    let thumbnail_state = state.subscribe();
    let _thumbnail_task = tokio::spawn(thumbnail::run_thumbnail_actor(
        thumbnail_io,
        state.subscribe(),
        move |key| {
            let session = thumbnail_session.clone();
            let state = thumbnail_state.clone();
            async move { session.fetch_thumbnail(key, &state).await }
        },
    ));
    let detail_state = detail.state.clone();
    let detail_active = detail.active.clone();
    let _camera_task = tokio::spawn(camera::run(
        session.clone(),
        camera_io,
        detail_state.clone(),
        state.subscribe(),
        shutdown.clone(),
    ));
    let (access, file_access) = watch::channel(Arc::new(files::Destinations::default()));
    let (upload_policy, formats) = watch::channel(None);
    let _file_task = tokio::spawn(files::run(
        session.clone(),
        state.subscribe(),
        detail,
        shutdown.clone(),
        access,
        formats,
        operation.subscribe(),
    ));
    let mut file_action: Option<(
        crate::shared::workspace::PrinterActionKind,
        tokio::task::JoinHandle<OperationState>,
    )> = None;
    let mut info_read_at = None;
    let mut single_nozzle_diameter = None;
    let mut pi_controls = false;
    let mut embedded_prusalink = false;
    let mut next_poll = tokio::time::Instant::now();
    while !*shutdown.borrow() {
        let result = tokio::select! {
            _ = shutdown.changed() => break,
            Some(action) = actions.recv() => {
                if matches!(action, PrinterAction::StartPrint { .. } | PrinterAction::UploadFile { .. }) {
                    if file_action.is_none() {
                        let kind = action.kind();
                        operation.send_replace(OperationState::Sending(kind));
                        file_action = Some((kind, tokio::spawn(files::execute(
                            session.clone(), state.subscribe(), detail_state.subscribe(), file_access.clone(), action,
                        ))));
                    }
                    continue;
                }
                let targets = if file_action.is_none() {
                    detail_state.borrow().temperature_targets.clone()
                } else {
                    Vec::new()
                };
                tokio::select! {
                    _ = shutdown.changed() => break,
                    () = session.control_printer(action, &state, &operation, &targets) => {}
                }
                next_poll = tokio::time::Instant::now();
                continue;
            }
            Some(command) = machine_actions.recv() => {
                if file_action.is_some() {
                    use crate::shared::control::{ControlError, ControlResult};
                    let _ = command.reply.send(ControlResult::Rejected(ControlError::Busy));
                } else {
                    tokio::select! {
                        _ = shutdown.changed() => break,
                        () = async {
                            use crate::shared::control::MachineAction;
                            match command.action {
                                MachineAction::DeleteFile { .. } => files::delete(&session, command, &state, &detail_state, &detail_active, &file_access).await,
                                _ => session.control_machine(command, &state, &detail_state, &detail_active).await,
                            }
                        } => {}
                    }
                    next_poll = tokio::time::Instant::now();
                }
                continue;
            }
            completed = async { (&mut file_action.as_mut().expect("pending file action").1).await }, if file_action.is_some() => {
                let (kind, _) = file_action.take().expect("completed file action");
                operation.send_replace(completed.unwrap_or(OperationState::Unknown(kind)));
                next_poll = tokio::time::Instant::now();
                continue;
            }
            result = async {
                tokio::time::sleep_until(next_poll).await;
                let reconnect = {
                    let current = state.borrow();
                    (!current.telemetry_ready).then(|| current.lan_peer.clone())
                };
                if let Some(peer) = reconnect {
                    peer.check(&host, port).await.map_err(|_| ReadError::Unreachable)?;
                }
                session.poll().await
            } => result,
        };
        match result {
            Ok(PollResult {
                observation: mut snapshot,
                job_id,
                mut devices,
                activity,
                file_transfer,
                filament_change_in_s,
                remaining_estimate_uncertain,
            }) => {
                let identity =
                    if info_read_at.is_none_or(|at: Instant| at.elapsed() >= INFO_INTERVAL) {
                        let (info, version) = tokio::select! {
                            _ = shutdown.changed() => break,
                            result = async {
                                tokio::join!(
                                    session.get::<Info>("/api/v1/info"),
                                    session.get::<Version>("/api/version"),
                                )
                            } => result,
                        };
                        info_read_at = Some(Instant::now());
                        Some((info.ok().flatten(), version.ok().flatten()))
                    } else {
                        None
                    };
                let mut accepted = false;
                let (mut machine, mut material_station) = {
                    let detail = detail_state.borrow();
                    (detail.machine.clone(), detail.capabilities.material_station)
                };
                let updated_formats = identity.as_ref().map(|(info, version)| {
                    files::upload_formats(
                        info.as_ref(),
                        version.as_ref(),
                        !snapshot.nozzles.is_empty(),
                    )
                });
                if let Some((info, version)) = identity {
                    material_station = match info.as_ref().and_then(|i| i.mmu) {
                        Some(true) => Support::Available,
                        Some(false) => Support::Unavailable,
                        None => Support::Unknown,
                    };
                    let mut device = crate::shared::machine::DeviceMetadata::default();
                    let mut server = None;
                    single_nozzle_diameter = None;
                    pi_controls = false;
                    embedded_prusalink = false;
                    if let Some(version) = version {
                        embedded_prusalink =
                            version.text.as_deref() == Some("PrusaLink") && version.sdk.is_none();
                        device.firmware_version = reported_label(version.firmware);
                        if version.sdk.is_some()
                            && let Some(model) = version
                                .original
                                .as_deref()
                                .and_then(|v| v.strip_prefix("PrusaLink "))
                        {
                            device.model = reported_label(Some(model.to_owned()));
                            pi_controls = device.model.is_some();
                            server = reported_label(version.server);
                            if let Some(info) = info {
                                device.reported_name = reported_label(info.name);
                                device.location_label = reported_label(info.location);
                                single_nozzle_diameter =
                                    info.nozzle_diameter.filter(|value| *value > 0.0);
                            }
                        }
                    }
                    machine.software = device
                        .firmware_version
                        .clone()
                        .map(|version| SoftwareVersion {
                            role: SoftwareRole::PrinterFirmware,
                            version,
                        })
                        .into_iter()
                        .chain(server.map(|version| SoftwareVersion {
                            role: SoftwareRole::ConnectionServer,
                            version,
                        }))
                        .collect();
                    machine.device = device;
                }
                // The Raspberry Pi API identifies the temperature channel as tool0.
                if let Some(diameter) = single_nozzle_diameter
                    && let [nozzle] = snapshot.nozzles.as_slice()
                {
                    let mut device = Device::new(ResourceId(3), DeviceKind::Nozzle, String::new());
                    device.telemetry_id = Some(nozzle.id);
                    device.nozzle_diameter_mm = Some(diameter);
                    devices.push(device);
                }
                snapshot.material_station_available = match material_station {
                    Support::Available => Some(true),
                    Support::Unavailable => Some(false),
                    Support::Unknown => None,
                };
                let start_print_after_job = embedded_prusalink && !snapshot.nozzles.is_empty();
                let temperature_targets = controls::temperature_targets(&snapshot, pi_controls);
                let active_job = job_id.filter(|_| {
                    matches!(
                        snapshot.status,
                        Some(PrintStatus::Printing | PrintStatus::Paused)
                    )
                });
                state.send_modify(|state| {
                    state.controls = PrinterControls::default();
                    if let Err(error) =
                        state.publish_snapshot_with_job(snapshot, Instant::now(), job_id)
                    {
                        let _ = state.set_connection(LanConnection::Incompatible);
                        let _ = state.record_error(error.to_string());
                    } else {
                        let supported = active_job.is_some();
                        state.controls = PrinterControls {
                            pause: supported,
                            resume: supported,
                            cancel: supported,
                            remote: true,
                            ..Default::default()
                        };
                        accepted = true;
                    }
                });
                if accepted {
                    if let Some(formats) = updated_formats {
                        let next = Some((state.borrow().connection_epoch, formats));
                        upload_policy.send_if_modified(|current| {
                            if *current == next {
                                return false;
                            }
                            *current = next;
                            true
                        });
                    }
                    detail_state.send_modify(|detail| {
                        let detail = Arc::make_mut(detail);
                        detail.live = true;
                        detail.revision = detail.revision.saturating_add(1);
                        detail.devices = devices;
                        detail.capabilities.material_station = material_station;
                        detail.machine.device = machine.device;
                        detail.machine.software = machine.software;
                        detail.machine.activity = activity;
                        detail.machine.file_transfer = file_transfer;
                        detail.machine.filament_change_in_s = filament_change_in_s;
                        detail.machine.remaining_estimate_uncertain = remaining_estimate_uncertain;
                        detail.temperature_targets = temperature_targets;
                        detail.start_print_after_job = start_print_after_job;
                        controls::publish_pi_controls(detail, pi_controls);
                    });
                    if matches!(*operation.borrow(), OperationState::ReadOnly) {
                        operation.send_replace(OperationState::Idle);
                    }
                }
            }
            Err(error) => {
                info_read_at = None;
                detail_state.send_modify(|detail| {
                    let detail = Arc::make_mut(detail);
                    detail.live = false;
                    detail.revision = detail.revision.saturating_add(1);
                });
                publish_error(&state, error);
                if matches!(error, ReadError::Credentials) {
                    break;
                }
            }
        }
        next_poll = tokio::time::Instant::now() + POLL;
    }
    if let Some((_, task)) = file_action {
        task.abort();
    }
}

fn online_epoch(state: &watch::Receiver<PrinterState>) -> Option<u64> {
    let state = state.borrow();
    (state.connection == LanConnection::Connected && state.telemetry_ready)
        .then_some(state.connection_epoch)
}

fn publish_error(state: &watch::Sender<PrinterState>, error: ReadError) {
    state.send_modify(|state| {
        state.controls = PrinterControls::default();
        let _ = state.set_connection(error.connection());
        let _ = state.record_error(error.message());
    });
}
