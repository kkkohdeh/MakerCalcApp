use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, KeyDownEvent,
    ParentElement as _, Window,
};

use crate::gpui_app::components::alert_dialog::{
    AlertDialog, DialogFooter, backdrop, cancel_button, initial_cancel_focus, view_presence,
};
use crate::gpui_app::components::button::Button;
use crate::gpui_app::{DetailTab, MakerCalcGpuiApp, PrinterEntry};
use crate::i18n::t;
use crate::shared::control::MachineAction;
use crate::shared::printer::PrintStatus;
use crate::shared::workspace::{PrinterFile, ReadStatus, ResourceId};
use crate::state::{LanConnection, LocalPrinterId};

#[derive(Clone, PartialEq)]
pub(in crate::gpui_app) struct PendingFileDelete {
    printer: LocalPrinterId,
    session: u64,
    epoch: u64,
    file: ResourceId,
    name: String,
}

pub(super) fn available(printer: &PrinterEntry, file: ResourceId) -> bool {
    printer.state.connection == LanConnection::Connected
        && printer.state.telemetry_ready
        && printer.state.telemetry.print_state == PrintStatus::Idle
        && printer.detail_state.live
        && printer.detail_state.files.status == ReadStatus::Ready
        && !printer.operation_state.is_pending()
        && printer
            .detail_state
            .file_details
            .get(&file)
            .is_some_and(|details| {
                details.status == ReadStatus::Ready
                    && details
                        .value
                        .as_ref()
                        .is_some_and(|details| details.can_delete)
            })
}

impl MakerCalcGpuiApp {
    pub(super) fn request_file_delete(
        &mut self,
        id: LocalPrinterId,
        file: PrinterFile,
        cx: &mut Context<Self>,
    ) {
        if let Some(printer) = self.printers.get(&id)
            && self.selected == Some(id)
            && self.selected_file == Some(file.id)
            && self.detail_tab == DetailTab::Files
            && !self.machine_controls.is_pending(id)
            && self.upload_dialogs_clear()
            && available(printer, file.id)
        {
            self.pending_file_delete = Some(PendingFileDelete {
                printer: id,
                session: printer.session_generation,
                epoch: printer.state.connection_epoch,
                file: file.id,
                name: file.display_name,
            });
            cx.notify();
        }
    }

    fn file_delete_printer(&self, pending: &PendingFileDelete) -> Option<&PrinterEntry> {
        let printer = self.printers.get(&pending.printer)?;
        (self.selected == Some(pending.printer)
            && self.selected_file == Some(pending.file)
            && self.detail_tab == DetailTab::Files
            && printer.session_generation == pending.session
            && printer.state.connection_epoch == pending.epoch
            && !self.machine_controls.is_pending(pending.printer)
            && available(printer, pending.file))
        .then_some(printer)
    }

    fn confirm_file_delete(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_file_delete.take() else {
            return;
        };
        let action = MachineAction::DeleteFile {
            file_id: pending.file,
        };
        if let Some(printer) = self.file_delete_printer(&pending) {
            match printer
                .operation
                .machine_action(pending.epoch, action.clone())
            {
                Ok(receiver) => self.track_machine_request(
                    pending.printer,
                    pending.session,
                    pending.epoch,
                    action,
                    receiver,
                    cx,
                ),
                Err(error) => self.push_toast(
                    crate::gpui_app::feedback::ToastKind::Error,
                    crate::gpui_app::materials::result_message(error),
                    None,
                    cx,
                ),
            }
        }
        cx.notify();
    }

    pub(in crate::gpui_app) fn render_file_delete(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let presence = view_presence(
            "delete-print-file",
            self.pending_file_delete.clone(),
            window,
            cx,
        )?;
        let focus = window
            .use_keyed_state("delete-file-focus", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let cancel =
            initial_cancel_focus("delete-print-file", &focus, presence.closing, window, cx);
        let disabled = presence.closing || self.file_delete_printer(&presence.value).is_none();
        Some(
            backdrop(
                "delete-print-file-modal",
                cx.theme().overlay,
                presence.alpha,
            )
            .on_key_down(cx.listener(|app, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    app.pending_file_delete = None;
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(
                AlertDialog::new("delete-print-file-dialog", presence.alpha)
                    .title(t!("files.delete.title"))
                    .description(t!("files.delete.description", name = presence.value.name))
                    .footer(
                        DialogFooter::new()
                            .child(
                                cancel_button(
                                    "cancel-delete-file",
                                    &cancel,
                                    presence.closing,
                                    t!("common.actions.cancel").into_owned(),
                                    cx,
                                )
                                .on_click(cx.listener(
                                    |app, _, _, cx| {
                                        app.pending_file_delete = None;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                Button::new("confirm-delete-file")
                                    .danger()
                                    .disabled(disabled)
                                    .label(t!("common.actions.delete"))
                                    .on_click(
                                        cx.listener(|app, _, _, cx| app.confirm_file_delete(cx)),
                                    ),
                            ),
                    ),
            )
            .focus_trap("delete-file-focus-trap", &focus)
            .into_any_element(),
        )
    }
}
