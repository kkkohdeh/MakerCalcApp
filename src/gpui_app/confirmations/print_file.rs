//! The file about to be printed, as its printer describes it.
use gpui_kit::base::{StyledExt as _, TestSupportExt as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement as _, ObjectFit, ParentElement as _,
    Styled as _, StyledImage as _, div, img, px,
};

use super::{PendingPrint, t};
use crate::gpui_app::PrinterEntry;
use crate::gpui_app::format::{format_bytes, format_duration};
use crate::gpui_app::history::reprint::changed_since;
use crate::shared::workspace::{FileDetails, PrinterFile, ReadStatus};

pub(super) fn reading(printer: &PrinterEntry, pending: &PendingPrint) -> bool {
    printer
        .detail_state
        .file_details
        .get(&pending.file_id)
        .is_some_and(|details| details.status == ReadStatus::Loading)
}

fn file<'a>(printer: &'a PrinterEntry, pending: &PendingPrint) -> Option<&'a PrinterFile> {
    let files = printer.detail_state.files.value.as_ref()?;
    files.iter().find(|file| file.id == pending.file_id)
}

/// Compared on every render: the list may be read again while the dialog is open.
pub(super) fn changed(printer: &PrinterEntry, pending: &PendingPrint) -> bool {
    pending
        .printed_at
        .zip(file(printer, pending))
        .is_some_and(|(finished, file)| changed_since(file, finished))
}

fn facts(details: Option<&FileDetails>, size: Option<u64>) -> Vec<(String, String)> {
    let analysis = details.map(|details| &details.analysis);
    let print = analysis.map(|analysis| &analysis.print);
    let celsius = |value: f64| format!("{value:.0} °C");
    [
        (
            t!("files.details.slicing.duration"),
            print
                .and_then(|print| print.estimated_seconds)
                .map(format_duration),
        ),
        (
            t!("files.details.slicing.filament"),
            analysis
                .and_then(|analysis| analysis.filament.length_mm)
                .map(|mm| format!("{:.2} m", mm / 1000.)),
        ),
        (
            t!("files.details.slicing.layers"),
            print
                .and_then(|print| print.total_layers)
                .map(|layers| layers.to_string()),
        ),
        (
            t!("files.details.slicing.planned_nozzle"),
            print
                .and_then(|print| print.nozzle_temperature_c)
                .map(celsius),
        ),
        (
            t!("files.details.slicing.planned_bed"),
            print.and_then(|print| print.bed_temperature_c).map(celsius),
        ),
        (
            t!("files.details.metadata.size"),
            size.map(|bytes| format_bytes(Some(bytes))),
        ),
    ]
    .into_iter()
    .filter_map(|(label, value)| Some((label.into_owned(), value?)))
    .collect()
}

pub(super) fn render(
    printer: Option<&PrinterEntry>,
    pending: &PendingPrint,
    printer_name: &str,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let file = printer.and_then(|printer| file(printer, pending));
    let details = printer
        .and_then(|printer| printer.detail_state.file_details.get(&pending.file_id))
        .and_then(|details| details.value.as_ref());
    let image = printer.and_then(|printer| {
        printer
            .file_image
            .get(details.and_then(|details| details.thumbnail.as_ref()))
    });
    let modified = file
        .and_then(|file| file.modified_at_unix_s)
        .and_then(|seconds| chrono::DateTime::from_timestamp(seconds as i64, 0))
        .map(|date| date.with_timezone(&chrono::Local).format("%d/%m/%Y %H:%M"));
    let size = file
        .and_then(|file| file.size_bytes)
        .or_else(|| details.and_then(|details| details.size_bytes));
    let facts = facts(details, size);
    v_flex()
        .w_full()
        .min_w_0()
        .gap_4()
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_4()
                .items_center()
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(88.))
                        .child(image.map_or_else(
                            || {
                                Icon::new(IconName::File)
                                    .with_size(px(40.))
                                    .text_color(muted)
                                    .into_any_element()
                            },
                            |image| {
                                img(image)
                                    .size_full()
                                    .object_fit(ObjectFit::Contain)
                                    .into_any_element()
                            },
                        )),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(muted)
                        .child(
                            div()
                                .id("start-print-file")
                                .test_support()
                                .w_full()
                                .text_sm()
                                .font_semibold()
                                .whitespace_normal()
                                .text_color(cx.theme().popover_foreground)
                                .child(pending.file_name.clone()),
                        )
                        .child(
                            div()
                                .id("start-print-printer")
                                .test_support()
                                .w_full()
                                .whitespace_normal()
                                .child(
                                    t!("printers.confirmations.start.printer", name = printer_name)
                                        .into_owned(),
                                ),
                        )
                        .children(modified.map(|date| {
                            t!("printers.confirmations.start.modified", date = date).into_owned()
                        })),
                ),
        )
        .children((!facts.is_empty()).then(|| {
            div()
                .grid()
                .grid_cols(3)
                .gap_3()
                .children(facts.into_iter().map(|(label, value)| {
                    v_flex()
                        .min_w_0()
                        .child(div().text_xs().text_color(muted).child(label))
                        .child(div().text_sm().font_medium().child(value))
                }))
        }))
        .children(
            printer
                .is_some_and(|printer| reading(printer, pending))
                .then(|| {
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("files.details.slicing.loading"))
                }),
        )
        .into_any_element()
}

/// A warning inside a dialog that is already a surface of its own.
pub(super) fn notice(id: &'static str, message: String, cx: &App) -> AnyElement {
    h_flex()
        .id(id)
        .test_support()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
        .text_sm()
        .text_color(cx.theme().warning)
        .child(
            div()
                .flex_none()
                .pt_0p5()
                .child(Icon::new(IconName::TriangleAlert).small()),
        )
        .child(div().flex_1().min_w_0().whitespace_normal().child(message))
        .into_any_element()
}
