//! Starts a recorded print again from the matching file on its printer.
use std::rc::Rc;

use chrono::{DateTime, Utc};
use gpui_kit::component::{ActiveTheme as _, Icon, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Styled as _, Window, div, px,
};

use super::super::components::button::Button;
use super::super::detail::DetailTab;
use super::super::files::print_disabled_reason;
use super::super::icons::SVG_REPRINT;
use super::super::{MakerCalcGpuiApp, PrinterEntry};
use super::sidebar::RowClickHandler;
use crate::i18n::t;
use crate::shared::history::HistoryRecord;
use crate::shared::workspace::{
    DetailRequest, PrinterFile, ReadResult, ReadStatus, ResourceId, Support,
};
use crate::state::LocalPrinterId;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Missing {
    Searching,
    NotFound,
    /// The printer only listed part of its files.
    NotListed,
    Duplicate,
    Unreadable,
}

impl Missing {
    fn text(self) -> String {
        match self {
            Self::Searching => t!("history.reprint.searching"),
            Self::NotFound => t!("history.reprint.not_found"),
            Self::NotListed => t!("history.reprint.not_listed"),
            Self::Duplicate => t!("history.reprint.duplicate"),
            Self::Unreadable => t!("history.reprint.unreadable"),
        }
        .into_owned()
    }
}

/// Records keep only the file name, so two files sharing it cannot be told apart.
fn find<'a>(
    files: &'a ReadResult<Vec<PrinterFile>>,
    name: &str,
) -> Result<&'a PrinterFile, Missing> {
    match files.status {
        ReadStatus::NotLoaded => return Err(Missing::Searching),
        ReadStatus::Loading if files.value.is_none() => return Err(Missing::Searching),
        ReadStatus::Unsupported | ReadStatus::Denied | ReadStatus::Error => {
            return Err(Missing::Unreadable);
        }
        ReadStatus::Loading | ReadStatus::Ready | ReadStatus::Limited => {}
    }
    let mut matches = files
        .value
        .iter()
        .flatten()
        .filter(|file| file.display_name == name);
    match (matches.next(), matches.next()) {
        (Some(file), None) => Ok(file),
        (Some(_), Some(_)) => Err(Missing::Duplicate),
        (None, _) if files.status == ReadStatus::Limited => Err(Missing::NotListed),
        (None, _) => Err(Missing::NotFound),
    }
}

fn finished_at(record: &HistoryRecord) -> DateTime<Utc> {
    record.ended_at.unwrap_or(record.last_observed_at)
}

/// A later write under the same name may hold a different print.
pub(in crate::gpui_app) fn changed_since(file: &PrinterFile, finished: DateTime<Utc>) -> bool {
    file.modified_at_unix_s
        .is_some_and(|modified| modified > finished.timestamp() as f64)
}

#[derive(Clone)]
pub(super) struct Reprint {
    blocked: Option<String>,
    on_click: RowClickHandler,
}

impl Reprint {
    /// `None` when the record has no file name or the printer exposes no files.
    pub(super) fn new(
        printer: &PrinterEntry,
        record: &HistoryRecord,
        cx: &Context<MakerCalcGpuiApp>,
    ) -> Option<Self> {
        let name = record.job.print_name.as_deref()?;
        if printer.detail_state.capabilities.files == Support::Unavailable {
            return None;
        }
        let live = printer.detail_state.live;
        let file = if live {
            find(&printer.detail_state.files, name)
        } else {
            Err(Missing::Searching)
        };
        // Without a live connection the file cannot be looked up: say why instead.
        let blocked = match file {
            Err(missing) if live => Some(missing.text()),
            _ => print_disabled_reason(printer, true)
                .map(|reason| t!("files.print.disabled.prefix", reason = reason).into_owned())
                .or_else(|| file.err().map(Missing::text)),
        };
        let id = printer.state.id;
        let target = file
            .ok()
            .map(|file| (file.id, name.to_owned(), finished_at(record)));
        Some(Self {
            blocked,
            on_click: Rc::new(cx.listener(move |app, _: &ClickEvent, _, cx| {
                if let Some((file, name, finished)) = target.clone() {
                    app.request_reprint(id, file, name, finished, cx);
                }
            })),
        })
    }

    pub(super) fn render(&self, cx: &App) -> AnyElement {
        let on_click = self.on_click.clone();
        v_flex()
            .w_full()
            .items_center()
            .gap_2()
            .child(
                Button::new("history-reprint")
                    .primary()
                    .w_full()
                    .max_w(px(320.))
                    .icon(Icon::default().data(SVG_REPRINT))
                    .label(t!("history.reprint.action"))
                    .disabled(self.blocked.is_some())
                    .on_click(
                        move |event: &ClickEvent, window: &mut Window, cx: &mut App| {
                            on_click(event, window, cx)
                        },
                    ),
            )
            .when_some(self.blocked.clone(), |column, reason| {
                column.child(
                    div()
                        .id("history-reprint-reason")
                        .w_full()
                        .text_xs()
                        .whitespace_normal()
                        .text_color(cx.theme().muted_foreground)
                        .child(reason),
                )
            })
            .into_any_element()
    }
}

impl MakerCalcGpuiApp {
    pub(in crate::gpui_app) fn global_history_printer(&self) -> Option<LocalPrinterId> {
        let sidebar = &self.history_view.sidebar;
        let (history_id, _) = sidebar.selected.as_ref()?;
        if !sidebar.open || !self.visual_active || self.selected.is_some() {
            return None;
        }
        self.printers
            .values()
            .find(|printer| &printer.history_id == history_id)
            .map(|printer| printer.state.id)
    }

    /// The printer whose recorded print is open, in its tab or in the shared history.
    pub(in crate::gpui_app) fn reprint_printer(&self, cx: &App) -> Option<LocalPrinterId> {
        let open = || {
            self.detail_tab == DetailTab::History
                && self
                    .history_view
                    .table
                    .read(cx)
                    .delegate()
                    .selected_record()
                    .is_some()
        };
        self.selected
            .filter(|_| open())
            .or_else(|| self.global_history_printer())
    }

    /// Lists again on every opened record: files may have been replaced since the last read.
    pub(in crate::gpui_app) fn read_reprint_files(&self, id: LocalPrinterId) {
        if let Some(printer) = self.printers.get(&id)
            && printer.detail_state.live
            && printer.detail_state.files.status != ReadStatus::Loading
        {
            let _ = printer.detail.requests.try_send(DetailRequest::ListFiles);
        }
    }

    /// A list request can be lost to a full queue or a reconnection: ask again, one at a time.
    pub(in crate::gpui_app) fn retry_reprint_files(&self, cx: &App) {
        if let Some(id) = self.reprint_printer(cx)
            && let Some(printer) = self.printers.get(&id)
            && printer.detail_state.files.status == ReadStatus::NotLoaded
            && printer.detail.requests.capacity() == printer.detail.requests.max_capacity()
        {
            self.read_reprint_files(id);
        }
    }

    fn request_reprint(
        &mut self,
        id: LocalPrinterId,
        file: ResourceId,
        name: String,
        finished: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) {
        self.inspect_file(id, file, cx);
        self.request_start_print(id, file, name, Some(finished), cx);
    }
}

#[cfg(test)]
#[path = "../../../test/gpui_app/reprint/test.rs"]
mod tests;
