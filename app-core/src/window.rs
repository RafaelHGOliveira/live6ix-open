//! The card window's Slint half: the compiled `ui/main.slint` and `show`, which copies a `View`
//! into its properties. Making the window, its callbacks, its font and the clipboard stay in the
//! App's `window.rs`.
use crate::view::{Screen, Tone, View, elide_middle};

slint::include_modules!();

/// Characters of the viewer link before it is elided in the middle.
const LINK_CHARS: usize = 40;

pub fn show(app: &AppWindow, v: &View) {
    let screen = match v.screen {
        Screen::Starting => "starting",
        Screen::Update => "update",
        Screen::Card => "card",
        Screen::End => "end",
    };
    let tone = match v.tone {
        Tone::Muted => "muted",
        Tone::Live => "live",
        Tone::Warning => "warning",
    };
    app.set_screen(screen.into());
    app.set_step(v.step.as_str().into());
    app.set_progress(v.progress.map_or(-1.0, |p| p as f32 / 100.0));
    app.set_summary(v.summary.as_str().into());
    app.set_update_text(v.update_text.as_str().into());
    app.set_status(v.status.as_str().into());
    app.set_detail(v.detail.as_str().into());
    app.set_tone(tone.into());
    app.set_viewer(elide_middle(&v.viewer, LINK_CHARS).into());
    app.set_viewer_shown(v.viewer_shown());
    app.set_reach(v.reach.as_str().into());
    app.set_reach_step(v.reach_step.as_str().into());
    app.set_host_shown(v.host_shown());
    app.set_warning(v.warning.as_deref().unwrap_or("").into());
    app.set_end_message(v.end_message.as_str().into());
    let [question, keep, end] = v.confirm();
    app.set_confirm_question(question.into());
    app.set_confirm_keep(keep.into());
    app.set_confirm_end(end.into());
    app.set_confirming(v.confirming);
    app.set_ending(v.ending);
}
