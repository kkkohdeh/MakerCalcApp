use super::light_help::light_binding_help;
use super::{MakerCalcGpuiApp, PrinterForm};
use crate::config::Protocol;
use crate::gpui_app::components::{
    checkbox::Checkbox,
    field::{self, Field},
    input::Input,
};
use crate::gpui_app::feedback;
use crate::i18n::t;
use crate::shared::printer::CredentialStatus;
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, Focusable as _, IntoElement as _, ParentElement as _, Styled as _,
};

impl MakerCalcGpuiApp {
    pub(super) fn render_credentials(
        &self,
        form: &PrinterForm,
        destination_locked: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editing = form.editing.is_some();
        let code_label = if form.protocol == Protocol::Bambulab {
            t!("printers.form.access_code.label")
        } else {
            t!("printers.form.check_code.label")
        }
        .into_owned();
        if matches!(form.protocol, Protocol::Flashforge | Protocol::Bambulab) {
            v_flex()
                .gap_3()
                .when(form.credential_rejected, |col| {
                    col.child(feedback::error_alert(
                        "printer-credentials-rejected",
                        &t!("printers.form.credentials.rejected_help"),
                        cx,
                    ))
                })
                .when(
                    !form.credential_rejected && form.credential_status != CredentialStatus::None,
                    |col| {
                        col.child(
                            field::description(cx)
                                .child(t!("printers.form.credentials.saved_help")),
                        )
                    },
                )
                .child(
                    Field::new("field-printer-serial")
                        .focus(form.serial_number.focus_handle(cx))
                        .disabled(self.mutation_pending)
                        .label(t!("printers.form.serial.label").into_owned())
                        .child(
                            Input::new(&form.serial_number)
                                .id("printer-form-serial")
                                .aria_label(t!("printers.form.serial.label").into_owned())
                                .disabled(self.mutation_pending),
                        ),
                )
                .child(
                    Field::new("field-printer-check-code")
                        .focus(form.check_code.focus_handle(cx))
                        .disabled(self.mutation_pending)
                        .label(code_label.clone())
                        .child(
                            Input::new(&form.check_code)
                                .id("printer-form-check-code")
                                .aria_label(code_label)
                                .disabled(self.mutation_pending),
                        ),
                )
                .into_any_element()
        } else {
            let moonraker = form.protocol == Protocol::Moonraker;
            let digest = form.protocol == Protocol::Prusalink && form.prusalink_digest;
            let label = if moonraker {
                t!("printers.form.api.label")
            } else if digest {
                t!("printers.prusalink.password")
            } else {
                t!("printers.prusalink.key_label")
            }
            .into_owned();
            v_flex()
                .gap_3()
                .when(moonraker, |col| {
                    col.child(
                        Checkbox::new("printer-tls")
                            .label(t!("printers.form.tls").into_owned())
                            .checked(form.tls)
                            .disabled(destination_locked)
                            .on_change(cx.listener(|app, value, _, cx| {
                                if let Some(form) = app.printer_form.as_mut() {
                                    form.tls = *value;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Field::new("field-trusted-lan").child(
                            Checkbox::new("trusted-lan")
                                .label(t!("printers.form.trusted_lan").into_owned())
                                .checked(form.trusted_lan)
                                .disabled(self.mutation_pending)
                                .on_change(cx.listener(|app, value, _, cx| {
                                    if let Some(form) = app.printer_form.as_mut() {
                                        form.trusted_lan = *value;
                                        cx.notify();
                                    }
                                })),
                        ),
                    )
                    .when(form.trusted_lan, |fields| {
                        fields.child(
                            field::description(cx)
                                .text_color(
                                    if editing && form.credential_status != CredentialStatus::None {
                                        cx.theme().yellow
                                    } else {
                                        cx.theme().muted_foreground
                                    },
                                )
                                .child(
                                    if editing && form.credential_status != CredentialStatus::None {
                                        t!("printers.form.trusted_lan_remove").into_owned()
                                    } else {
                                        t!("printers.form.trusted_lan_help").into_owned()
                                    },
                                ),
                        )
                    })
                })
                .when(!moonraker, |fields| {
                    fields.child(
                        Checkbox::new("printer-prusalink-digest")
                            .label(t!("printers.prusalink.digest").into_owned())
                            .checked(digest)
                            .disabled(self.mutation_pending)
                            .on_change(cx.listener(|app, enabled, window, cx| {
                                if let Some(form) = app.printer_form.as_mut() {
                                    form.prusalink_digest = *enabled;
                                    let placeholder = if *enabled {
                                        t!("printers.prusalink.password")
                                    } else {
                                        t!("printers.prusalink.key_placeholder")
                                    };
                                    form.api_key.update(cx, |input, cx| {
                                        input.set_value("", window, cx);
                                        input.set_placeholder(placeholder.into_owned(), window, cx);
                                    });
                                    form.serial_number.update(cx, |input, cx| {
                                        input.set_value("", window, cx);
                                        input.set_placeholder(
                                            t!("printers.prusalink.username").into_owned(),
                                            window,
                                            cx,
                                        );
                                    });
                                }
                                cx.notify();
                            })),
                    )
                })
                .when(digest, |fields| {
                    let user = t!("printers.prusalink.username").into_owned();
                    fields.child(
                        Field::new("field-prusalink-username")
                            .focus(form.serial_number.focus_handle(cx))
                            .disabled(self.mutation_pending)
                            .label(user.clone())
                            .child(
                                Input::new(&form.serial_number)
                                    .id("prusalink-username")
                                    .aria_label(user)
                                    .disabled(self.mutation_pending),
                            ),
                    )
                })
                .when(!moonraker || !form.trusted_lan, |fields| {
                    fields
                        .when(form.credential_rejected, |col| {
                            col.child(feedback::error_alert(
                                "printer-api-rejected",
                                &(if moonraker {
                                    t!("printers.form.api.rejected_help")
                                } else {
                                    t!("printers.prusalink.credentials")
                                }),
                                cx,
                            ))
                        })
                        .when(
                            !form.credential_rejected
                                && form.credential_status != CredentialStatus::None,
                            |col| {
                                col.child(field::description(cx).child(if digest {
                                    t!("printers.prusalink.saved_digest")
                                } else {
                                    t!("printers.form.api.saved_help")
                                }))
                            },
                        )
                        .child(
                            Field::new("field-printer-api-key")
                                .focus(form.api_key.focus_handle(cx))
                                .disabled(self.mutation_pending)
                                .label(label.clone())
                                .child(
                                    Input::new(&form.api_key)
                                        .id("printer-form-api-key")
                                        .aria_label(label)
                                        .disabled(self.mutation_pending),
                                ),
                        )
                })
                .when(moonraker, |col| {
                    col.child(
                        Field::new("field-printer-build-area-light")
                            .focus(form.build_area_light.focus_handle(cx))
                            .disabled(self.mutation_pending)
                            .label(t!("printers.form.light_area.label").into_owned())
                            .child(
                                Input::new(&form.build_area_light)
                                    .aria_label(t!("printers.form.light_area.label").into_owned())
                                    .id("printer-build-area-light")
                                    .disabled(self.mutation_pending)
                                    .suffix(light_binding_help(
                                        "build-area-light-help",
                                        t!("printers.form.light_area.label").into_owned(),
                                        "output_pin caselight",
                                    )),
                            ),
                    )
                    .child(
                        Field::new("field-printer-toolhead-light")
                            .focus(form.toolhead_light.focus_handle(cx))
                            .disabled(self.mutation_pending)
                            .label(t!("printers.form.light_toolhead.label").into_owned())
                            .child(
                                Input::new(&form.toolhead_light)
                                    .aria_label(
                                        t!("printers.form.light_toolhead.label").into_owned(),
                                    )
                                    .id("printer-toolhead-light")
                                    .disabled(self.mutation_pending)
                                    .suffix(light_binding_help(
                                        "toolhead-light-help",
                                        t!("printers.form.light_toolhead.label").into_owned(),
                                        "output_pin toolhead",
                                    )),
                            ),
                    )
                })
                .into_any_element()
        }
    }
}
