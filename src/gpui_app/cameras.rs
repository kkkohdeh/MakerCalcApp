//! Periodic captures while a camera is on screen, and the view with every camera.
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, AsyncApp, Context, Image, InteractiveElement as _, IntoElement,
    ParentElement as _, RenderImage, Styled as _, div, px,
};

use super::components::button::Button;
use super::components::card;
use super::components::scroll_area::ScrollAreaExt as _;
use super::detail::DetailTab;
use super::icons::SVG_CAMERA;
use super::media::{camera_cell, image_format};
use super::overview::{reported_camera, shows_camera};
use super::{MakerCalcGpuiApp, bay};
use crate::i18n::t;
use crate::shared::workspace::{CameraRequest, ReadStatus};
use crate::state::{LanConnection, LocalPrinterId};

const REFRESH: Duration = Duration::from_secs(5);

/// Decoded here because GPUI's own image cache never evicts, and captures keep coming.
pub(super) async fn decode(frame: bytes::Bytes, cx: &AsyncApp) -> Option<Arc<RenderImage>> {
    let format = image_format(&frame)?;
    let renderer = cx.update(|cx| cx.svg_renderer());
    cx.background_spawn(async move {
        Image::from_bytes(format, frame.to_vec())
            .to_image_data(renderer)
            .ok()
    })
    .await
}

impl MakerCalcGpuiApp {
    fn cameras_on_screen(&self) -> bool {
        self.cameras_open && self.selected.is_none() && self.visual_active
    }

    pub(super) fn detail_on_screen(&self, id: LocalPrinterId) -> bool {
        self.selected == Some(id)
            || self.cameras_on_screen()
            || self.global_history_printer() == Some(id)
            || self
                .pending_print
                .as_ref()
                .is_some_and(|pending| pending.printer_id == id)
    }

    /// Detail reads cost printer traffic, so only the printers on screen keep them on.
    pub(super) fn sync_detail_interest(&self) {
        for (id, printer) in &self.printers {
            let wanted = self.detail_on_screen(*id);
            printer
                .detail
                .active
                .send_if_modified(|active| std::mem::replace(active, wanted) != wanted);
        }
    }

    /// Requests a capture only for cameras on screen, one at a time per printer.
    pub(super) fn refresh_cameras(&mut self) {
        let all = self.cameras_on_screen();
        for (id, printer) in &mut self.printers {
            let shown = all || self.selected == Some(*id) && self.detail_tab == DetailTab::Overview;
            if !shown
                || printer.state.connection != LanConnection::Connected
                || !printer.state.telemetry_ready
            {
                continue;
            }
            if matches!(
                printer.camera_state.status,
                ReadStatus::Loading | ReadStatus::Denied | ReadStatus::Unsupported
            ) || printer
                .camera_requested_at
                .is_some_and(|at| at.elapsed() < REFRESH)
            {
                continue;
            }
            if let Some(id) = reported_camera(printer)
                && printer
                    .camera
                    .requests
                    .try_send(CameraRequest::Load { id })
                    .is_ok()
            {
                printer.camera_requested_at = Some(Instant::now());
            }
        }
    }

    pub(super) fn render_cameras_toggle(&self, named: bool, cx: &Context<Self>) -> Button {
        let label = t!("printers.camera.title");
        Button::new("cameras-toggle")
            .small()
            .ghost()
            .toggled(self.cameras_open)
            .icon(Icon::default().data(SVG_CAMERA))
            .accessibility_label(label.clone())
            .when(!named, |button| button.tooltip(label.clone()))
            .when(named, |button| button.label(label))
            .on_click(cx.listener(|app, _, _, cx| {
                app.cameras_open = !app.cameras_open;
                app.sync_detail_interest();
                app.refresh_cameras();
                cx.notify();
            }))
    }

    pub(super) fn render_cameras(&self, columns: usize, cx: &mut Context<Self>) -> AnyElement {
        let cards = self
            .ordered_printers()
            .filter(|(_, printer)| shows_camera(printer) || reported_camera(printer).is_some())
            .map(|(id, printer)| {
                let title = Button::new("camera-printer")
                    .ghost()
                    .small()
                    .label(printer.name.clone())
                    .on_click(cx.listener(move |app, _, _, cx| app.select_printer(id, cx)));
                card::surface(false, cx)
                    .id(("camera-card", id.0 as usize))
                    .test_support()
                    .h(px(380.))
                    .px_4()
                    .child(camera_cell(
                        printer,
                        reported_camera(printer),
                        Some(title),
                        cx,
                    ))
            })
            .collect::<Vec<_>>();
        let empty = cards.is_empty();
        v_flex()
            .id("camera-wall")
            .size_full()
            .px_5()
            .pt_3()
            .pb_5()
            .items_center()
            .scroll_area()
            .child(
                div()
                    .grid()
                    .w(px(bay::grid_width(columns)))
                    .flex_shrink_0()
                    .grid_cols(columns as u16)
                    .gap_4()
                    .children(cards),
            )
            .when(empty, |wall| {
                wall.child(
                    div()
                        .id("camera-wall-empty")
                        .test_support()
                        .py_8()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("printers.camera.wall_empty")),
                )
            })
            .into_any_element()
    }
}
