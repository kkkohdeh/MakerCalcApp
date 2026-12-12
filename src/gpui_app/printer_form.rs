use super::components::button::Button;
use super::components::field::Field;
use super::components::input::Input;
use super::components::radio_group::{Radio, RadioGroup};
use super::components::scroll_area::ScrollAreaExt as _;
use super::components::switch::Switch;
use crate::i18n::t;
use gpui_kit::base::{FocusTrapElement as _, TestSupportExt as _};
use gpui_kit::component::input::InputState;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    Window, div, px,
};

use crate::config::{MoonrakerLightBinding, MoonrakerLightBindings, PrinterDraft, Protocol};
use crate::discovery::Candidate;
use crate::edge::{EdgeAction, EdgeCommand};
use crate::shared::printer::{CredentialStatus, EditableConnectionView};
use crate::state::LocalPrinterId;

use super::MakerCalcGpuiApp;

mod credentials;
mod light_help;
use super::components::{alert_dialog::backdrop, dialog};
use super::feedback::{ToastKind, log_config_operation};

#[derive(Clone)]
pub(crate) struct PrinterForm {
    recovery: Option<(u64, std::net::Ipv4Addr)>,
    pub(crate) editing: Option<LocalPrinterId>,
    pub(crate) protocol: Protocol,
    pub(crate) build_area_light: Entity<InputState>,
    pub(crate) toolhead_light: Entity<InputState>,
    pub(crate) name: Entity<InputState>,
    pub(crate) host: Entity<InputState>,
    pub(crate) port: Entity<InputState>,
    pub(crate) api_key: Entity<InputState>,
    pub(crate) serial_number: Entity<InputState>,
    pub(crate) check_code: Entity<InputState>,
    pub(crate) trusted_lan: bool,
    pub(crate) remote_physical: bool,
    prusalink_digest: bool,
    pub(crate) tls: bool,
    pub(crate) discovered: Option<Candidate>,
    pub(crate) credential_status: CredentialStatus,
    pub(crate) credential_rejected: bool,
    pub(crate) duplicate_match: Option<(LocalPrinterId, String)>,
}

pub(super) fn same_printer_endpoint(
    draft: &PrinterDraft,
    connection: &EditableConnectionView,
) -> bool {
    let normalize = |host: &str| {
        let host = host.trim().trim_matches(['[', ']']).trim_end_matches('.');
        host.parse::<std::net::IpAddr>()
            .map_or_else(|_| host.to_ascii_lowercase(), |ip| ip.to_string())
    };
    normalize(&draft.host) == normalize(&connection.host)
        && draft.port == connection.port
        && draft.tls == connection.tls
        && draft.protocol.unwrap_or_default() == connection.protocol
}

pub(super) fn printer_save_action(
    editing: Option<LocalPrinterId>,
    draft: PrinterDraft,
    recovered_session: Option<u64>,
) -> EdgeAction {
    match editing {
        Some(id) => EdgeAction::UpdatePrinter {
            id,
            draft,
            recovered_session,
        },
        None => EdgeAction::AddPrinter(draft),
    }
}

impl MakerCalcGpuiApp {
    pub(super) fn empty_printer_form(window: &mut Window, cx: &mut Context<Self>) -> PrinterForm {
        PrinterForm {
            editing: None,
            recovery: None,
            protocol: Protocol::Moonraker,
            build_area_light: cx.new(|cx| {
                InputState::new(window, cx).placeholder(t!("printers.form.light_area.placeholder"))
            }),
            toolhead_light: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t!("printers.form.light_toolhead.placeholder"))
            }),
            name: cx.new(|cx| {
                InputState::new(window, cx).placeholder(t!("printers.form.name.placeholder"))
            }),
            host: cx.new(|cx| InputState::new(window, cx).placeholder("192.168.1.100")),
            port: cx.new(|cx| InputState::new(window, cx).default_value("7125")),
            api_key: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t!("printers.form.api.optional"))
                    .masked(true)
            }),
            serial_number: cx.new(|cx| {
                InputState::new(window, cx).placeholder(t!("printers.form.serial.placeholder"))
            }),
            check_code: cx.new(|cx| {
                InputState::new(window, cx).placeholder(t!("printers.form.check_code.placeholder"))
            }),
            trusted_lan: true,
            remote_physical: false,
            prusalink_digest: false,
            tls: false,
            discovered: None,
            credential_status: CredentialStatus::None,
            credential_rejected: false,
            duplicate_match: None,
        }
    }

    pub(super) fn open_new_printer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.printer_form.is_none() {
            self.printer_form_opener = window.focused(cx);
        }
        self.clear_finder();
        self.mutation_error = None;
        self.printer_form = Some(Self::empty_printer_form(window, cx));
        self.printer_form_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn open_edit_printer(
        &mut self,
        id: LocalPrinterId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.printer_form.is_none() {
            self.printer_form_opener = window.focused(cx);
        }
        self.clear_finder();
        let Some(printer) = self.printers.get(&id) else {
            return;
        };
        let view = &printer.connection_view;
        let is_configured = view.credential_status != CredentialStatus::None;
        let is_rejected = printer.state.connection == crate::state::LanConnection::NeedsCredentials;
        let api_key_placeholder = if is_rejected {
            if is_configured {
                t!("printers.form.credentials.rejected").into_owned()
            } else {
                t!("printers.form.api.rejected").into_owned()
            }
        } else if is_configured {
            t!("printers.form.api.saved").into_owned()
        } else if view.protocol == Protocol::Prusalink {
            t!("printers.prusalink.key_placeholder").into_owned()
        } else {
            t!("printers.form.api.connect_optional").into_owned()
        };
        let ff_placeholder = if is_rejected {
            if is_configured {
                t!("printers.form.credentials.rejected").into_owned()
            } else {
                t!("printers.form.credentials.required").into_owned()
            }
        } else if is_configured {
            t!("printers.form.credentials.saved").into_owned()
        } else {
            String::new()
        };
        self.mutation_error = None;
        self.printer_form = Some(PrinterForm {
            editing: Some(id),
            recovery: None,
            protocol: view.protocol,
            build_area_light: cx.new(|cx| {
                InputState::new(window, cx).default_value(
                    view.light_bindings
                        .build_area
                        .as_ref()
                        .map(MoonrakerLightBinding::display_value)
                        .unwrap_or_default(),
                )
            }),
            toolhead_light: cx.new(|cx| {
                InputState::new(window, cx).default_value(
                    view.light_bindings
                        .toolhead
                        .as_ref()
                        .map(MoonrakerLightBinding::display_value)
                        .unwrap_or_default(),
                )
            }),
            name: cx.new(|cx| InputState::new(window, cx).default_value(printer.name.clone())),
            host: cx.new(|cx| InputState::new(window, cx).default_value(view.host.clone())),
            port: cx.new(|cx| InputState::new(window, cx).default_value(view.port.to_string())),
            api_key: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(api_key_placeholder)
                    .masked(true)
            }),
            serial_number: cx.new(|cx| {
                InputState::new(window, cx).placeholder(
                    if view.credential_status == CredentialStatus::Digest {
                        t!("printers.prusalink.username").into_owned()
                    } else {
                        ff_placeholder.clone()
                    },
                )
            }),

            check_code: cx.new(|cx| InputState::new(window, cx).placeholder(ff_placeholder)),
            trusted_lan: view.trusted_lan,
            remote_physical: view.remote_physical,
            prusalink_digest: view.credential_status == CredentialStatus::Digest,
            tls: view.tls,
            discovered: None,
            credential_status: view.credential_status,
            credential_rejected: is_rejected,
            duplicate_match: None,
        });
        self.printer_form_focus.focus(window, cx);
        cx.notify();
    }

    fn find_new_ip(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.printer_form.as_mut() else {
            return;
        };
        let Some(printer) = form.editing.and_then(|id| self.printers.get(&id)) else {
            return;
        };
        if self.mutation_pending || self.finder_task.is_some() || self.finder.is_some() {
            return;
        }
        let Some(old) = crate::discovery::recovery::literal(&printer.host) else {
            return;
        };
        let Some(peer) = printer.state.lan_peer.known() else {
            self.mutation_error = Some(t!("printers.recovery.unknown").into_owned());
            cx.notify();
            return;
        };
        self.mutation_error = None;
        form.recovery = None;
        let session = printer.session_generation;
        let port = printer.port;
        let discovery = self.discovery.clone();
        self.finder_generation += 1;
        let generation = self.finder_generation;
        self.finder_task = Some(cx.spawn(async move |app, cx| {
            let result = discovery.find_peer(old, port, peer).await;
            let _ = app.update(cx, |app, cx| {
                if app.finder_generation != generation {
                    return;
                }
                app.finder_task = None;
                if let Some(form) = app.printer_form.as_mut()
                    && let Some(printer) = form.editing.and_then(|id| app.printers.get(&id))
                    && printer.session_generation == session
                    && !app.mutation_pending
                {
                    match result {
                        Ok(ip) => form.recovery = Some((session, ip)),
                        Err(error) => app.mutation_error = Some(error),
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn render_recovery(&self, form: &PrinterForm, cx: &mut Context<Self>) -> Option<AnyElement> {
        let printer = self.printers.get(&form.editing?)?;
        if printer.protocol != form.protocol
            || crate::discovery::recovery::literal(&printer.host).is_none()
        {
            return None;
        }
        let searching = self.finder_task.is_some();
        let label = if searching {
            t!("printers.finder.searching")
        } else {
            t!("printers.recovery.find")
        };
        let suggestion = form
            .recovery
            .filter(|(generation, _)| *generation == printer.session_generation);
        let panel = v_flex()
            .gap_2()
            .child(
                Button::new("printer-find-new-ip")
                    .outline()
                    .small()
                    .label(label.into_owned())
                    .disabled(self.mutation_pending || searching)
                    .on_click(cx.listener(|app, _, _, cx| app.find_new_ip(cx))),
            )
            .when_some(suggestion, |panel, (_, ip)| {
                let chosen = form.host.read(cx).value().as_ref() == ip.to_string();
                let description =
                    t!("printers.recovery.review", old = &printer.host, new = ip).into_owned();
                panel
                    .child(
                        super::components::field::description(cx)
                            .whitespace_normal()
                            .child(description),
                    )
                    .when(!chosen, |panel| {
                        panel.child(
                            Button::new("printer-use-new-ip")
                                .small()
                                .label(t!("printers.recovery.apply", ip = ip).into_owned())
                                .disabled(self.mutation_pending)
                                .on_click(cx.listener(move |app, _, window, cx| {
                                    if let Some(form) = &app.printer_form
                                        && form.recovery == suggestion
                                        && !app.mutation_pending
                                    {
                                        form.host.update(cx, |input, cx| {
                                            input.set_value(ip.to_string(), window, cx)
                                        });
                                        cx.notify();
                                    }
                                })),
                        )
                    })
            });
        Some(panel.into_any_element())
    }

    pub(super) fn close_printer_form(&mut self, cx: &mut Context<Self>) {
        if !self.mutation_pending {
            self.clear_finder();
            self.printer_form = None;
            self.mutation_error = None;
            cx.notify();
        }
    }

    pub(super) fn set_form_protocol(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(form) = self.printer_form.as_mut() {
            let previous = form.protocol;
            form.protocol = match index {
                1 => Protocol::Flashforge,
                2 => Protocol::Bambulab,
                3 => Protocol::Prusalink,
                _ => Protocol::Moonraker,
            };
            if form.protocol != Protocol::Moonraker {
                form.tls = false;
            }
            if (previous == Protocol::Prusalink) != (form.protocol == Protocol::Prusalink) {
                form.prusalink_digest = false;
                let placeholder = if form.protocol == Protocol::Prusalink {
                    t!("printers.prusalink.key_placeholder")
                } else {
                    t!("printers.form.api.optional")
                };
                form.api_key.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.set_placeholder(placeholder.into_owned(), window, cx);
                });
            }
            if form.editing.is_none()
                && let Some(port) = crate::config::printer_port_suggestion(
                    previous,
                    form.protocol,
                    &form.port.read(cx).value(),
                )
            {
                form.port
                    .update(cx, |input, cx| input.set_value(port, window, cx));
            }
            cx.notify();
        }
    }

    pub(super) fn submit_new_printer(&mut self, cx: &mut Context<Self>) {
        if self.mutation_pending
            || self.searching_printer()
            || (self.finder.is_none() && self.finder_task.is_some())
        {
            return;
        }
        let Some(form) = self.printer_form.as_mut() else {
            return;
        };
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let name = value(&form.name);
        let host = value(&form.host);
        let port = match value(&form.port).trim().parse::<u16>() {
            Ok(port) if port > 0 => port,
            _ => {
                self.mutation_error = Some(t!("printers.form.errors.port").into_owned());
                cx.notify();
                return;
            }
        };
        let (trusted_lan, api_key) = match form.protocol {
            Protocol::Prusalink if form.prusalink_digest => {
                let user = value(&form.serial_number);
                let password = value(&form.api_key);
                if user.trim().is_empty()
                    && password.is_empty()
                    && form.editing.is_some()
                    && form.credential_status == CredentialStatus::Digest
                {
                    (false, None)
                } else if let Some(secret) =
                    crate::config::prusalink_digest_secret(user.trim(), &password)
                {
                    (false, Some(secret))
                } else {
                    self.mutation_error =
                        Some(t!("printers.prusalink.digest_required").into_owned());
                    cx.notify();
                    return;
                }
            }
            Protocol::Moonraker | Protocol::Prusalink => {
                let trusted_lan = form.protocol == Protocol::Moonraker && form.trusted_lan;
                let key = value(&form.api_key);
                let trimmed = key.trim();
                if trimmed.contains('•') {
                    self.mutation_error = Some(t!("printers.form.errors.api_mask").into_owned());
                    cx.notify();
                    return;
                }
                let api_key = (!trusted_lan && !trimmed.is_empty()).then(|| trimmed.to_owned());
                (trusted_lan, api_key)
            }
            Protocol::Flashforge | Protocol::Bambulab => {
                let serial = value(&form.serial_number);
                let code = value(&form.check_code);
                let s_trim = serial.trim();
                let c_trim = code.trim();
                if s_trim.contains('•') || c_trim.contains('•') {
                    self.mutation_error =
                        Some(t!("printers.form.errors.credential_mask").into_owned());
                    cx.notify();
                    return;
                }
                if s_trim.contains(':') || c_trim.contains(':') {
                    self.mutation_error = Some(t!("printers.form.errors.colon").into_owned());
                    cx.notify();
                    return;
                }
                let (trusted_lan, credential) = if form.editing.is_some() {
                    match (s_trim.is_empty(), c_trim.is_empty()) {
                        (true, true) => (false, None),
                        (false, false) => (false, Some(format!("{s_trim}:{c_trim}"))),
                        _ => {
                            self.mutation_error =
                                Some(t!("printers.form.errors.credentials_pair").into_owned());
                            cx.notify();
                            return;
                        }
                    }
                } else if form.protocol == Protocol::Bambulab {
                    if s_trim.is_empty() || c_trim.is_empty() {
                        self.mutation_error =
                            Some(t!("printers.form.errors.access_code_required").into_owned());
                        cx.notify();
                        return;
                    }
                    (false, Some(format!("{s_trim}:{c_trim}")))
                } else {
                    match (s_trim.is_empty(), c_trim.is_empty()) {
                        (true, true) => (true, None),
                        (false, true) => (false, Some(s_trim.to_owned())),
                        (false, false) => (false, Some(format!("{s_trim}:{c_trim}"))),
                        (true, false) => {
                            self.mutation_error =
                                Some(t!("printers.form.errors.serial_required").into_owned());
                            cx.notify();
                            return;
                        }
                    }
                };
                (trusted_lan, credential)
            }
        };
        let light_bindings = if form.protocol == Protocol::Moonraker {
            let build_area = MoonrakerLightBinding::parse_optional(&value(&form.build_area_light));
            let toolhead = MoonrakerLightBinding::parse_optional(&value(&form.toolhead_light));
            match (build_area, toolhead) {
                (Ok(build_area), Ok(toolhead)) => MoonrakerLightBindings {
                    build_area,
                    toolhead,
                },
                (Err(error), _) | (_, Err(error)) => {
                    self.mutation_error = Some(error.to_string());
                    cx.notify();
                    return;
                }
            }
        } else {
            MoonrakerLightBindings::default()
        };
        let toast_name = name.clone();
        let draft = PrinterDraft {
            name,
            host,
            port,
            tls: form.tls,
            api_key,
            trusted_lan,
            remote_physical: form.remote_physical,
            protocol: Some(form.protocol),
            light_bindings,
        };
        let recovered_session = form
            .recovery
            .and_then(|(session, ip)| (draft.host.trim() == ip.to_string()).then_some(session));
        if let Some((&existing_id, existing_printer)) =
            self.printers.iter().find(|(id, printer)| {
                Some(**id) != form.editing
                    && same_printer_endpoint(&draft, &printer.connection_view)
            })
        {
            let existing_name = existing_printer.name.clone();
            form.duplicate_match = Some((existing_id, existing_name.clone()));
            self.mutation_error =
                Some(t!("printers.form.duplicate", name = &existing_name).into_owned());
            cx.notify();
            return;
        }
        form.duplicate_match = None;
        let discovered = form.discovered.clone();
        let log_id = form.editing;
        let log_action = if log_id.is_some() {
            "update_printer"
        } else {
            "add_printer"
        };
        let actions = self.edge_actions.clone();
        self.mutation_pending = true;
        self.mutation_error = None;
        cx.spawn(async move |app, cx| {
            let result = async {
                if let Some(candidate) = discovered {
                    crate::edge::verify_discovered_printer(&candidate, &draft).await?;
                }
                let action = printer_save_action(log_id, draft, recovered_session);
                let (reply, response) = tokio::sync::oneshot::channel();
                actions
                    .try_send(EdgeCommand { action, reply })
                    .map_err(|_| t!("common.errors.send").into_owned())?;
                response
                    .await
                    .unwrap_or_else(|_| Err(t!("common.errors.controller_closed").into_owned()))
            }
            .await;
            let _ = app.update(cx, |app, cx| {
                app.mutation_pending = false;
                log_config_operation(log_action, log_id, &result, app);
                match result {
                    Ok(()) => {
                        app.clear_finder();
                        app.printer_form = None;
                        app.push_toast(
                            ToastKind::Success,
                            if log_id.is_some() {
                                t!("printers.form.saved").into_owned()
                            } else {
                                t!("printers.form.added").into_owned()
                            },
                            Some(toast_name),
                            cx,
                        );
                    }
                    Err(error) => {
                        app.push_toast(
                            ToastKind::Error,
                            t!("printers.form.save_error").into_owned(),
                            Some(error.clone()),
                            cx,
                        );
                        app.mutation_error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_printer_form(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let presence = dialog::present(
            "printer-form-dialog",
            self.printer_form.clone().map(|form| {
                (
                    form,
                    self.finder
                        .as_ref()
                        .map(|finder| std::rc::Rc::new(finder.view_for_exit())),
                )
            }),
            self.printer_form_opener.clone(),
            window,
            cx,
        )?;
        let (form, finder) = &presence.value;
        let editing = form.editing.is_some();
        let remote_supported = form
            .editing
            .and_then(|id| self.printers.get(&id))
            .is_some_and(|printer| {
                printer.connection_view.protocol == form.protocol && printer.state.controls.remote
            });
        let searching = finder.as_ref().is_some_and(|finder| !finder.confirming);
        let search_panel = searching.then(|| self.render_finder(finder.as_deref(), cx));
        let title = if searching {
            t!("printers.form.search_title").into_owned()
        } else if editing {
            t!("printers.form.edit_title").into_owned()
        } else if form.discovered.is_some() {
            t!("printers.form.confirm_title").into_owned()
        } else {
            t!("printers.form.add_title").into_owned()
        };
        let protocol_index = match form.protocol {
            Protocol::Moonraker => 0,
            Protocol::Flashforge => 1,
            Protocol::Bambulab => 2,
            Protocol::Prusalink => 3,
        };
        let protocol_options = [
            "Moonraker / Klipper",
            "FlashForge",
            "Bambu Lab",
            "PrusaLink",
        ]
        .into_iter()
        .enumerate()
        .map(|(index, label)| Radio::new(index).label(label));
        let is_discovered = form.discovered.is_some();
        let destination_locked = self.mutation_pending || is_discovered;
        let credentials = self.render_credentials(form, destination_locked, cx);

        Some(
            backdrop(
                "printer-form-modal-backdrop",
                cx.theme().overlay,
                presence.alpha,
            )
            .on_click(cx.listener(|app, _, _, cx| app.close_printer_form(cx)))
            .child(dialog::animated(
                "printer-form-zoom",
                dialog::surface("printer-form-modal-dialog", title.clone(), cx)
                    .max_w(px(600.))
                    .w_full()
                    .h((window.viewport_size().height - px(48.))
                        .min(px(780.))
                        .max(px(240.)))
                    .max_h(
                        (window.viewport_size().height - px(48.))
                            .min(px(780.))
                            .max(px(240.)),
                    )
                    .on_key_down(cx.listener(|app, event: &KeyDownEvent, _, cx| {
                        if event.keystroke.key == "escape" && app.pending_delete.is_none() {
                            app.close_printer_form(cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        dialog::header()
                            .id("printer-form-title-row")
                            .test_support()
                            .child(dialog::title().child(title)),
                    )
                    .child(
                        Button::new("close-form-x")
                            .ghost()
                            .small()
                            .size(px(28.))
                            .absolute()
                            .top(px(8.))
                            .right(px(8.))
                            .icon(IconName::Close)
                            .accessibility_label(t!("common.actions.close").into_owned())
                            .disabled(self.mutation_pending)
                            .on_click(cx.listener(|app, _, _, cx| app.close_printer_form(cx))),
                    )
                    .child(
                        v_flex()
                            .flex_auto()
                            .min_h_0()
                            .gap_4()
                            .scroll_area()
                            .when_some(search_panel, |panel, search| panel.child(search))
                            .when(!searching, |panel| {
                                panel
                                    .when(finder.is_some(), |panel| {
                                        panel.child(
                                            Button::new("finder-back")
                                                .ghost()
                                                .small()
                                                .label(t!("printers.form.back").into_owned())
                                                .disabled(self.mutation_pending)
                                                .on_click(cx.listener(|app, _, window, cx| {
                                                    if let Some(finder) = app.finder.as_mut() {
                                                        finder.confirming = false;
                                                    }
                                                    app.printer_form_focus.focus(window, cx);
                                                    cx.notify();
                                                })),
                                        )
                                    })
                                    .when(is_discovered, |panel| {
                                        panel.child(
                                            div()
                                                .id("printer-form-discovered-notice")
                                                .test_support()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .whitespace_normal()
                                                .child(if editing {
                                                    t!("printers.form.discovered_existing")
                                                        .into_owned()
                                                } else {
                                                    t!("printers.form.discovered_new").into_owned()
                                                }),
                                        )
                                    })
                                    .child(
                                        Field::new("field-printer-protocol")
                                            .disabled(destination_locked)
                                            .label(t!("printers.form.protocol").into_owned())
                                            .child(
                                                RadioGroup::new("printer-protocol")
                                                    .children(protocol_options)
                                                    .selected_index(Some(protocol_index))
                                                    .disabled(destination_locked)
                                                    .on_change(cx.listener(
                                                        |app, index, window, cx| {
                                                            app.set_form_protocol(
                                                                *index, window, cx,
                                                            );
                                                        },
                                                    )),
                                            ),
                                    )
                                    .child(
                                        Field::new("field-printer-name")
                                            .focus(form.name.focus_handle(cx))
                                            .disabled(self.mutation_pending)
                                            .label(t!("printers.form.name.label").into_owned())
                                            .child(
                                                Input::new(&form.name)
                                                    .aria_label(
                                                        t!("printers.form.name.label").into_owned(),
                                                    )
                                                    .id("printer-form-name")
                                                    .disabled(self.mutation_pending),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_3()
                                            .child(
                                                Field::new("field-printer-host")
                                                    .flex_1()
                                                    .focus(form.host.focus_handle(cx))
                                                    .disabled(destination_locked)
                                                    .label(
                                                        t!("printers.form.host.label").into_owned(),
                                                    )
                                                    .child(
                                                        Input::new(&form.host)
                                                            .aria_label(
                                                                t!("printers.form.host.label")
                                                                    .into_owned(),
                                                            )
                                                            .id("printer-form-host")
                                                            .disabled(destination_locked),
                                                    ),
                                            )
                                            .child(
                                                Field::new("field-printer-port")
                                                    .flex_1()
                                                    .focus(form.port.focus_handle(cx))
                                                    .disabled(destination_locked)
                                                    .label(
                                                        t!("printers.form.port.label").into_owned(),
                                                    )
                                                    .child(
                                                        Input::new(&form.port)
                                                            .aria_label(
                                                                t!("printers.form.port.label")
                                                                    .into_owned(),
                                                            )
                                                            .id("printer-form-port")
                                                            .disabled(destination_locked),
                                                    ),
                                            ),
                                    )
                                    .when(is_discovered, |panel| {
                                        panel.child(
                                            super::components::field::description(cx).child(
                                                t!("printers.form.destination_locked").into_owned(),
                                            ),
                                        )
                                    })
                                    .when(finder.is_none() && !is_discovered, |panel| {
                                        panel.children(self.render_recovery(form, cx))
                                    })
                                    .child(credentials)
                                    .when(remote_supported, |panel| {
                                        panel.child(
                                            Switch::new("printer-remote-physical")
                                                .label(
                                                    t!("printers.form.remote_physical")
                                                        .into_owned(),
                                                )
                                                .checked(form.remote_physical)
                                                .disabled(self.mutation_pending)
                                                .on_change(cx.listener(|app, value, _, cx| {
                                                    if let Some(form) = app.printer_form.as_mut() {
                                                        form.remote_physical = *value;
                                                        cx.notify();
                                                    }
                                                })),
                                        )
                                    })
                            })
                            .when_some(self.mutation_error.as_ref(), |panel, error| {
                                panel.child(super::feedback::error_alert(
                                    "printer-form-error",
                                    error,
                                    cx,
                                ))
                            }),
                    )
                    .when_some(form.duplicate_match.clone(), |dialog, (id, name)| {
                        dialog.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    Button::new("open-existing-duplicate-printer")
                                        .outline()
                                        .small()
                                        .label(t!("printers.form.edit_existing", name = name))
                                        .disabled(self.mutation_pending)
                                        .on_click(cx.listener(move |app, _, window, cx| {
                                            app.open_edit_printer(id, window, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t!("printers.form.keep_identity")),
                                ),
                        )
                    })
                    .child(
                        dialog::footer(window, cx)
                            .id("printer-form-footer")
                            .test_support()
                            .justify_between()
                            .items_center()
                            .child(h_flex().when_else(
                                searching,
                                |row| {
                                    row.child(
                                        Button::new("discovery-manual")
                                            .ghost()
                                            .label(t!("printers.form.manual").into_owned())
                                            .disabled(self.mutation_pending)
                                            .on_click(cx.listener(|app, _, window, cx| {
                                                app.open_manual_printer(window, cx)
                                            })),
                                    )
                                },
                                |row| {
                                    row.when_some(form.editing, |row, edit_id| {
                                        row.child(
                                            Button::new("delete-printer-form")
                                                .danger()
                                                .outline()
                                                .label(t!("printers.form.delete").into_owned())
                                                .disabled(self.mutation_pending)
                                                .on_click(cx.listener(
                                                    move |app, _, window, cx| {
                                                        app.request_delete_printer(
                                                            edit_id, window, cx,
                                                        );
                                                    },
                                                )),
                                        )
                                    })
                                    .when(
                                        !editing && self.finder.is_none(),
                                        |row| {
                                            row.child(
                                                Button::new("printer-search-network")
                                                    .ghost()
                                                    .label(
                                                        t!("printers.form.search_network")
                                                            .into_owned(),
                                                    )
                                                    .disabled(self.mutation_pending)
                                                    .on_click(cx.listener(|app, _, window, cx| {
                                                        app.open_finder(window, cx)
                                                    })),
                                            )
                                        },
                                    )
                                },
                            ))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new("cancel-printer-form")
                                            .label(t!("common.actions.cancel").into_owned())
                                            .disabled(self.mutation_pending)
                                            .on_click(cx.listener(|app, _, _, cx| {
                                                app.close_printer_form(cx)
                                            })),
                                    )
                                    .when(!searching, |row| {
                                        row.child(
                                            Button::new("save-printer-form")
                                                .primary()
                                                .label(
                                                    if self.mutation_pending
                                                        && form.discovered.is_some()
                                                    {
                                                        t!("printers.form.verifying").into_owned()
                                                    } else if self.mutation_pending {
                                                        t!("common.actions.saving").into_owned()
                                                    } else if editing {
                                                        t!("printers.form.save_changes")
                                                            .into_owned()
                                                    } else {
                                                        t!("printers.form.save_new").into_owned()
                                                    },
                                                )
                                                .disabled(
                                                    self.mutation_pending
                                                        || (self.finder.is_none()
                                                            && self.finder_task.is_some()),
                                                )
                                                .on_click(cx.listener(|app, _, _, cx| {
                                                    app.submit_new_printer(cx)
                                                })),
                                        )
                                    }),
                            ),
                    ),
                presence.alpha,
                presence.closing,
            ))
            .focus_trap("printer-form-focus-trap", &self.printer_form_focus)
            .into_any_element(),
        )
    }
}
