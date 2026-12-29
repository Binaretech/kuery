//! Controls shared by the toolbars and bars around the content: icon buttons
//! with tooltips, the primary button, segmented controls, pills and key hints.
//! They are plain elements so every toolbar looks the same.

use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    BoxShadow, Div, ElementId, FocusHandle, FontWeight, InteractiveElement, ParentElement as _,
    Role, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Toggled, div, px,
};

use crate::theme::{self, color};

/// A line inside an element's edges, where no scrolled or clipped parent
/// cuts it off.
pub fn focus_ring(tone: u32) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(0.), color(tone))
            .spread_radius(px(2.))
            .inset(),
    ]
}

pub trait Pressable: Sized {
    /// Makes a clickable element a button for the keyboard and screen
    /// readers: Tab reaches it, Enter and Space press it.
    fn pressable(self, name: impl Into<SharedString>) -> Self {
        self.pressable_ringed(name, theme::ACCENT)
    }

    /// The same, with the focus ring in `ring`, for accent or light fills.
    fn pressable_ringed(self, name: impl Into<SharedString>, ring: u32) -> Self;
}

impl Pressable for Stateful<Div> {
    fn pressable_ringed(self, name: impl Into<SharedString>, ring: u32) -> Self {
        self.role(Role::Button)
            .aria_label(name)
            .tab_index(0)
            .focus_visible(|s| s.shadow(focus_ring(ring)))
            // A click leaves the focus where it was, in the editor for one.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
    }
}

pub trait Pane: InteractiveElement {
    /// Tracks `focus` and takes it on a click anywhere inside, even on a
    /// button, so the pane's shortcuts apply.
    fn pane(self, focus: &FocusHandle) -> Self {
        let pane = focus.clone();
        self.track_focus(focus)
            .capture_any_mouse_down(move |_, window, cx| {
                if !pane.contains_focused(window, cx) {
                    window.focus(&pane, cx);
                }
            })
    }
}

impl<E: InteractiveElement> Pane for E {}

/// A 32×30 icon button with a tooltip (which names its shortcut, if any).
/// Disabled ones are dimmed and ignore clicks: give them no handler.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    tooltip: impl Into<SharedString>,
    enabled: bool,
) -> Stateful<Div> {
    let tooltip: SharedString = tooltip.into();
    div()
        .id(id)
        .w(px(32.))
        .h(px(30.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .text_color(color(if enabled {
            theme::TEXT_SECONDARY
        } else {
            0x4a4a50
        }))
        .when(enabled, |button| {
            button.hover(|s| s.bg(color(theme::ACTIVE)).text_color(color(theme::TEXT)))
        })
        .child(icon.into().size(px(16.)))
        .when(enabled, |button| button.pressable(tooltip.clone()))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
}

/// The one strong button of a toolbar: accent fill, icon, label and a quiet
/// key hint.
pub fn primary_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    label: impl Into<SharedString>,
    hint: Option<&'static str>,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .pressable_ringed(label.clone(), 0xffffff)
        .h(px(30.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(7.))
        .pl(px(10.))
        .pr(px(12.))
        .rounded(px(7.))
        .bg(color(theme::ACCENT))
        .text_color(color(0xffffff))
        .font_weight(FontWeight::MEDIUM)
        .hover(|s| s.bg(color(0x4796ff)))
        .child(icon.into().size(px(12.)))
        .child(label)
        .children(hint.map(|hint| {
            div()
                .text_size(px(11.))
                .text_color(color(0xffffff).opacity(0.7))
                .child(hint)
        }))
}

/// A small text button for clusters like the transaction pill. `strong`
/// makes it the light, filled one (Commit, Save).
pub fn pill_button(id: impl Into<ElementId>, label: &'static str, strong: bool) -> Stateful<Div> {
    let ring = if strong {
        theme::SELECTION
    } else {
        theme::ACCENT
    };
    div()
        .id(id)
        .pressable_ringed(label, ring)
        .h(px(22.))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .text_size(px(12.))
        .when(strong, |b| {
            b.bg(color(theme::TEXT))
                .text_color(color(theme::GROUND))
                .font_weight(FontWeight::SEMIBOLD)
                .hover(|s| s.bg(color(0xffffff)))
        })
        .when(!strong, |b| {
            b.text_color(color(0xc7c7cc))
                .hover(|s| s.bg(color(theme::ACTIVE_STRONG)))
        })
        .child(label)
}

/// The rounded frame of a pill cluster (transaction, staged changes).
pub fn pill() -> Div {
    div()
        .h(px(30.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .pl(px(10.))
        .pr(px(4.))
        .rounded(px(7.))
        .bg(color(theme::CONTROL))
        .border_1()
        .border_color(color(theme::CONTROL_BORDER))
        .text_size(px(12.))
}

/// The frame of a segmented control.
pub fn segmented() -> Div {
    div()
        .h(px(30.))
        .flex_shrink_0()
        .flex()
        .p(px(2.))
        .rounded(px(7.))
        .bg(color(theme::CONTROL))
        .border_1()
        .border_color(color(theme::CONTROL_BORDER))
        .text_size(px(12.))
}

/// One option of a segmented control.
pub fn segment(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    label: impl Into<SharedString>,
    active: bool,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .pressable(label.clone())
        .aria_toggled(if active {
            Toggled::True
        } else {
            Toggled::False
        })
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(9.))
        .rounded(px(5.))
        .when(active, |s| {
            s.bg(color(theme::ACTIVE_STRONG))
                .text_color(color(theme::TEXT))
                .font_weight(FontWeight::MEDIUM)
        })
        .when(!active, |s| {
            s.text_color(color(theme::TEXT_TERTIARY))
                .hover(|s| s.text_color(color(theme::TEXT)))
        })
        .child(icon.into().size(px(12.)))
        .child(label)
}

/// A thin vertical rule between toolbar groups.
pub fn toolbar_divider() -> Div {
    div()
        .w(px(1.))
        .h(px(20.))
        .mx(px(4.))
        .flex_shrink_0()
        .bg(color(theme::CONTROL_BORDER))
}

/// A small dot, e.g. an environment or an open transaction.
pub fn dot(tone: u32) -> Div {
    div()
        .size(px(6.))
        .flex_shrink_0()
        .rounded_full()
        .bg(color(tone))
}

/// A key hint like `⌘K`.
pub fn kbd(keys: impl Into<SharedString>, mono: SharedString) -> Div {
    div()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(color(theme::ACTIVE))
        .text_color(color(theme::TEXT_SECONDARY))
        .font_family(mono)
        .text_size(px(11.))
        .child(keys.into())
}

#[cfg(test)]
mod tests {
    use gpui_kit::{
        AppContext as _, Context, IntoElement, KeyUpEvent, Keystroke, Modifiers, Render,
        TestAppContext, Window, point,
    };

    use super::*;

    struct Panel {
        focus: FocusHandle,
        pressed: Vec<&'static str>,
    }

    impl Render for Panel {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let press = |name: &'static str, cx: &mut Context<Self>| {
                pill_button(name, name, false)
                    .on_click(cx.listener(move |this, _, _, _| this.pressed.push(name)))
            };
            div()
                .size_full()
                .pane(&self.focus)
                .child(press("one", cx))
                .child(press("two", cx))
        }
    }

    #[gpui::test]
    async fn keys_press_what_tab_reaches_and_clicks_leave_the_focus(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme::apply(cx);
        });
        let (window, panel) = crate::test_support::open_test_window(cx, |cx| {
            gpui_kit::open_window(Default::default(), cx, |_, cx| {
                cx.new(|cx| Panel {
                    focus: cx.focus_handle(),
                    pressed: Vec::new(),
                })
            })
        });
        cx.run_until_parked();
        let mut cx = gpui_kit::VisualTestContext::from_window(window, cx);
        for key in ["enter", "space"] {
            cx.simulate_keystrokes("tab");
            cx.simulate_keystrokes(key);
            let keystroke = Keystroke::parse(key).unwrap();
            cx.simulate_event(KeyUpEvent { keystroke });
        }
        panel.read_with(&cx, |panel, _| assert_eq!(panel.pressed, ["one", "two"]));

        // A click takes the focus to the pane, never to the button.
        cx.update(|window, cx| window.blur(cx));
        cx.simulate_click(point(px(6.), px(8.)), Modifiers::default());
        cx.update(|window, cx| {
            assert_eq!(panel.read(cx).pressed, ["one", "two", "one"]);
            assert!(panel.read(cx).focus.is_focused(window));
        });
    }
}
