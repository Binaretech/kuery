//! Pieces every view of the panel shares, so they all look alike.
use super::*;
use gpui_kit::{Div, ElementId};

/// A small icon button. `label` is its tooltip and its name.
pub(super) fn quiet_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    label: &'static str,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(Icon::new(icon).size(px(14.)))
        .accessibility_label(label)
        .tooltip(label)
}

pub(super) fn card() -> Div {
    v_flex()
        .rounded(px(8.))
        .border_1()
        .border_color(color(theme::HAIRLINE))
        .bg(color(theme::GROUND))
        .overflow_hidden()
}

pub(super) fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_color(color(theme::TEXT))
        .font_weight(FontWeight::MEDIUM)
        .child(text.into())
}

pub(super) fn section_title(title: &'static str, action: Option<Button>) -> Div {
    h_flex()
        .justify_between()
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(theme::TEXT_SECONDARY))
                .child(title),
        )
        .children(action)
}

pub(super) fn note(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(color(theme::TEXT_TERTIARY))
        .child(text.into())
}

/// The levels in force in one or two words.
pub(super) fn level_summary(levels: &[Level]) -> &'static str {
    match levels {
        [] => "Nothing shared",
        [first, rest @ ..] if rest.iter().all(|level| level == first) => first.label(),
        _ => "Mixed levels",
    }
}

/// What a chat with Kuery's tools would share if it started now.
pub(super) fn reach(shared: &[(String, Level)]) -> String {
    let names = match shared {
        [] => {
            return "Nothing to share yet. Open a SQL connection, or choose one in Permissions."
                .into();
        }
        [(name, _)] => name.clone(),
        [(first, _), (second, _)] => format!("{first} and {second}"),
        [(first, _), rest @ ..] => format!("{first} and {} more", rest.len()),
    };
    let levels: Vec<_> = shared.iter().map(|(_, level)| *level).collect();
    format!("Shares {names} · {}", level_summary(&levels))
}

/// `2026-12-31T22:17:42Z` → `2026-12-31 22:17 UTC`. Any other form stays as
/// the agent wrote it.
pub(super) fn session_date(date: &str) -> String {
    match (date.get(..10), date.get(10..11), date.get(11..16)) {
        (Some(day), Some("T"), Some(time)) if date.ends_with('Z') => format!("{day} {time} UTC"),
        _ => date.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_chat_says_what_it_would_share() {
        let shared = |names: &[(&str, Level)]| {
            let shared: Vec<_> = names.iter().map(|(n, l)| (n.to_string(), *l)).collect();
            reach(&shared)
        };
        assert!(shared(&[]).starts_with("Nothing to share yet."));
        assert_eq!(shared(&[("shop", Level::Read)]), "Shares shop · Read only");
        assert_eq!(
            shared(&[("shop", Level::Read), ("store", Level::Write)]),
            "Shares shop and store · Mixed levels"
        );
        assert_eq!(
            shared(&[("a", Level::Ask), ("b", Level::Ask), ("c", Level::Ask)]),
            "Shares a and 2 more · Ask before each read"
        );
        assert_eq!(level_summary(&[]), "Nothing shared");
    }

    #[test]
    fn only_utc_dates_are_rewritten() {
        assert_eq!(session_date("2026-12-31T22:17:42Z"), "2026-12-31 22:17 UTC");
        for other in ["2026-12-31T22:17:42+02:00", "yesterday", "", "añoñoñoñoZ"] {
            assert_eq!(session_date(other), other);
        }
    }
}
