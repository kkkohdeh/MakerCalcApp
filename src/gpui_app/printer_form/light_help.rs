use crate::i18n::t;
use gpui_kit::base::{Align, Placement, StyledExt as _, TestSupportExt as _};
use gpui_kit::component::{IconName, v_flex};
use gpui_kit::{
    InteractiveElement as _, ParentElement as _, Role, StatefulInteractiveElement as _,
    Styled as _, div, px,
};

use super::super::components::{button::Button, hover_card::HoverCard, input_group};

pub(super) fn light_binding_help(
    id: &'static str,
    title: String,
    example: &'static str,
) -> HoverCard {
    let help = t!("printers.form.light_help", example = example).into_owned();
    HoverCard::new(
        format!("{id}-hover"),
        input_group::icon_button(
            Button::new(id)
                .ghost()
                .icon(IconName::Info)
                .accessibility_label(
                    t!(
                        "printers.form.light_accessibility",
                        title = title,
                        help = help
                    )
                    .into_owned(),
                ),
        ),
        v_flex()
            .id(format!("{id}-content"))
            .test_support()
            .role(Role::Tooltip)
            .aria_label(help.clone())
            .w_full()
            .min_w_0()
            .gap_2()
            .whitespace_normal()
            .child(div().font_semibold().child(title.clone()))
            .child(help.clone()),
    )
    .width(px(340.))
    .placement(Placement::Top, Align::End)
}
