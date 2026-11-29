//! Codec advice for the host window (server/public/advice.js), from the facts of the host `count`.
//! A line is a list of parts: `Text` is the app's words, `Name` a viewer's self-declared name, drawn
//! apart and never parsed.
use crate::bitrate::{better, codec_name};
use crate::protocol::{Advice, Codec, Transport};

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    Name(String),
}

fn names(list: &[String]) -> Vec<Part> {
    let mut parts = Vec::new();
    for (i, name) in list.iter().enumerate() {
        if i > 0 {
            parts.push(Part::Text(", ".into()));
        }
        parts.push(Part::Name(name.clone()));
    }
    parts
}

/// No best common codec means some viewer doesn't declare even H.264: no codec is safe to promise.
fn for_everyone(best: Option<Codec>) -> String {
    match best {
        Some(b) => format!("{} works for everyone.", codec_name(b)),
        None => "No codec works for everyone.".into(),
    }
}

/// `names` followed by the app's words.
fn named(list: &[String], words: String) -> Vec<Part> {
    let mut line = names(list);
    line.push(Part::Text(words));
    line
}

/// The Codec option's text: how many viewers can't decode `codec`. Auto passes the codec it resolves to.
pub fn codec_label(base: &str, advice: Option<&Advice>, codec: Codec) -> String {
    let n = advice.and_then(|a| a.blocked.iter().find(|b| b.codec == codec)).map_or(0, |b| b.names.len());
    if n > 0 { format!("{base} ({n} can't watch)") } else { base.to_string() }
}

/// What auto picks from (spec 2026-10-08-auto-codec-by-audience 5): the approved codecs no viewer is missing.
pub fn allowed_codecs(approved: &[Codec], advice: Option<&Advice>) -> Vec<Codec> {
    approved.iter().copied().filter(|c| !advice.is_some_and(|a| a.blocked.iter().any(|b| b.codec == *c))).collect()
}

/// current: the codec on air while streaming, the form's effective codec otherwise. auto_codec: what
/// auto resolves to with this audience, None when chosen by hand. transport: the session's; Direct
/// gives `unreachable` its own sentence (spec 2026-10-08-direct-mode 3.3).
pub fn advice_lines(advice: Option<&Advice>, current: Option<Codec>, streaming: bool, auto_codec: Option<Codec>, transport: Transport) -> Vec<Vec<Part>> {
    let (Some(a), Some(current)) = (advice, current) else { return Vec::new() };
    let mut lines = Vec::new();
    if let Some(best) = a.best_common
        && better(best, current)
    {
        // On auto the app goes back by itself, after its 60 s wait.
        let words = if streaming && auto_codec == Some(best) {
            format!("Everyone decodes {} again: Auto switches back within a minute.", codec_name(best))
        } else {
            format!("Everyone decodes {}, more efficient than {}.", codec_name(best), codec_name(current))
        };
        lines.push(vec![Part::Text(words)]);
    }
    for b in &a.blocked {
        if b.codec != current {
            // "Held back" is for codecs better than both the current and the best common one.
            if better(b.codec, current) && a.best_common.is_none_or(|best| better(b.codec, best)) {
                let mut line = vec![Part::Text(format!("{} held back by: ", codec_name(b.codec)))];
                line.extend(names(&b.names));
                line.push(Part::Text(".".into()));
                lines.push(line);
            }
        } else if !streaming {
            // While streaming the cannot-decode line names them; before Start switching is still free.
            lines.push(named(&b.names, format!(" won't be able to watch in {}. {}", codec_name(current), for_everyone(a.best_common))));
        }
    }
    // Only while streaming: after Stop or a restart the last count still names the old codec's viewers.
    if !streaming {
        return lines;
    }
    if !a.cannot_decode.is_empty() {
        lines.push(named(&a.cannot_decode, format!(" cannot decode {}. {}", codec_name(current), for_everyone(a.best_common))));
    }
    if transport == Transport::Direct {
        if !a.failed.is_empty() {
            lines.push(named(&a.failed, " couldn't connect.".into()));
        }
        if !a.unreachable.is_empty() {
            lines.push(named(&a.unreachable, " couldn't connect directly. Switch to Server so they can watch.".into()));
        }
    } else if !a.failed.is_empty() || !a.unreachable.is_empty() {
        let both: Vec<String> = a.failed.iter().chain(&a.unreachable).cloned().collect();
        lines.push(named(&both, " couldn't connect.".into()));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Blocked;

    fn blocked(codec: Codec, names: &[&str]) -> Blocked {
        Blocked { codec, names: names.iter().map(|n| n.to_string()).collect() }
    }
    fn list(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }
    fn text(line: &[Part]) -> String {
        line.iter().map(|p| match p { Part::Text(t) | Part::Name(t) => t.as_str() }).collect()
    }
    fn texts_with(a: &Advice, current: Codec, streaming: bool, auto: Option<Codec>, transport: Transport) -> Vec<String> {
        advice_lines(Some(a), Some(current), streaming, auto, transport).iter().map(|l| text(l)).collect()
    }
    fn texts(a: &Advice, current: Codec, streaming: bool) -> Vec<String> {
        texts_with(a, current, streaming, None, Transport::Server)
    }
    use Codec::{Av1, H264, H265};

    #[test]
    fn nothing_to_say() {
        assert!(advice_lines(None, Some(H264), true, None, Transport::Server).is_empty());
        assert!(advice_lines(Some(&Advice::default()), None, false, None, Transport::Server).is_empty(), "no codec yet (no inventory)");
        assert!(texts(&Advice { best_common: Some(Av1), ..Advice::default() }, Av1, true).is_empty(), "already on the best");
    }

    #[test]
    fn a_better_codec_works_for_everyone() {
        assert_eq!(texts(&Advice { best_common: Some(Av1), ..Advice::default() }, H264, true), ["Everyone decodes AV1, more efficient than H.264."]);
    }

    #[test]
    fn held_back_by_names_as_separate_parts() {
        let a = Advice { best_common: Some(H264), blocked: vec![blocked(Av1, &["Dalua", "Firefox on Windows"])], ..Advice::default() };
        let t = |s: &str| Part::Text(s.into());
        let n = |s: &str| Part::Name(s.into());
        assert_eq!(advice_lines(Some(&a), Some(H264), true, None, Transport::Server), vec![vec![t("AV1 held back by: "), n("Dalua"), t(", "), n("Firefox on Windows"), t(".")]]);
    }

    #[test]
    fn streaming_the_current_codecs_blocked_entry_is_skipped_cannot_decode_names_them() {
        let a = Advice { cannot_decode: list(&["Dalua"]), best_common: Some(H265), blocked: vec![blocked(Av1, &["Dalua"])], ..Advice::default() };
        assert_eq!(texts(&a, Av1, true), ["Dalua cannot decode AV1. H.265 works for everyone."]);
    }

    #[test]
    fn before_start_the_current_codecs_blocked_entry_warns_who_wont_watch() {
        let a = Advice { best_common: Some(H264), blocked: vec![blocked(Av1, &["Dalua"])], ..Advice::default() };
        assert_eq!(texts(&a, Av1, false), ["Dalua won't be able to watch in AV1. H.264 works for everyone."]);
    }

    #[test]
    fn no_common_codec_never_claims_h264_works_for_everyone() {
        let a = Advice { cannot_decode: list(&["X"]), blocked: vec![blocked(Av1, &["X"]), blocked(H265, &["X"]), blocked(H264, &["X"])], ..Advice::default() };
        let lines = texts(&a, H264, true);
        assert!(lines.contains(&"X cannot decode H.264. No codec works for everyone.".to_string()));
        assert!(!lines.iter().any(|l| l.contains("H.264 works")));
    }

    #[test]
    fn failed_viewers() {
        assert_eq!(texts(&Advice { failed: list(&["Pedro"]), best_common: Some(H264), ..Advice::default() }, H264, true), ["Pedro couldn't connect."]);
    }

    #[test]
    fn a_name_that_looks_like_markup_or_a_sentence_stays_a_name_part() {
        let a = Advice { failed: list(&["<img src=x onerror=alert(1)>", "Everyone decodes AV1."]), best_common: Some(H264), ..Advice::default() };
        let lines = advice_lines(Some(&a), Some(H264), true, None, Transport::Server);
        let names: Vec<&Part> = lines[0].iter().filter(|p| matches!(p, Part::Name(_))).collect();
        assert_eq!(names, [&Part::Name("<img src=x onerror=alert(1)>".into()), &Part::Name("Everyone decodes AV1.".into())]);
    }

    #[test]
    fn codec_label_says_how_many_viewers_lose_a_codec() {
        let a = Advice { best_common: Some(H264), blocked: vec![blocked(Av1, &["Dalua", "Ana"]), blocked(H265, &["Dalua"])], ..Advice::default() };
        assert_eq!(codec_label("AV1", Some(&a), Av1), "AV1 (2 can't watch)");
        assert_eq!(codec_label("H.265", Some(&a), H265), "H.265 (1 can't watch)");
        assert_eq!(codec_label("H.264", Some(&a), H264), "H.264", "not in blocked: nobody loses it");
        assert_eq!(codec_label("Auto (AV1)", Some(&a), Av1), "Auto (AV1) (2 can't watch)", "Auto follows the codec it resolves to");
        assert_eq!(codec_label("AV1", None, Av1), "AV1", "no count yet");
    }

    #[test]
    fn before_start_a_codec_worse_than_the_best_common_still_warns_who_loses_it() {
        let a = Advice { best_common: Some(Av1), blocked: vec![blocked(H265, &["Firefox on Windows"])], ..Advice::default() };
        assert_eq!(texts(&a, H265, false), ["Everyone decodes AV1, more efficient than H.265.", "Firefox on Windows won't be able to watch in H.265. AV1 works for everyone."]);
    }

    #[test]
    fn held_back_lists_only_codecs_better_than_the_best_common() {
        let a = Advice { best_common: Some(Av1), blocked: vec![blocked(H265, &["Firefox on Windows"])], ..Advice::default() };
        assert!(texts(&a, Av1, true).is_empty(), "H.265 is not better than AV1: nothing is held back");
    }

    #[test]
    fn not_streaming_a_count_from_before_stop_doesnt_name_the_old_codecs_viewers() {
        let a = Advice { cannot_decode: list(&["Dalua"]), failed: list(&["Pedro"]), best_common: Some(H264), blocked: vec![blocked(Av1, &["Dalua"])], ..Advice::default() };
        assert_eq!(texts(&a, H264, false), ["AV1 held back by: Dalua."], "form now on H.264: no cannotDecode or failed line");
        assert_eq!(texts(&a, Av1, false), ["Dalua won't be able to watch in AV1. H.264 works for everyone."], "named once, not twice");
    }

    #[test]
    fn held_back_never_lists_a_codec_worse_than_the_current_one() {
        let a = Advice { best_common: Some(H264), blocked: vec![blocked(H265, &["Firefox on Windows"])], ..Advice::default() };
        assert!(texts(&a, Av1, false).is_empty(), "host picked AV1 by hand: H.265 holds nothing back");
        let none = Advice { blocked: vec![blocked(Av1, &["X"]), blocked(H265, &["X"]), blocked(H264, &["X"])], ..Advice::default() };
        assert!(texts(&none, Av1, true).is_empty(), "no common codec, on AV1: H.265 and H.264 are not held back");
    }

    #[test]
    fn direct_unreachable_viewers_are_told_to_switch_server_keeps_one_sentence() {
        let a = Advice { failed: list(&["Bia"]), unreachable: list(&["Ana"]), best_common: Some(H264), ..Advice::default() };
        assert_eq!(texts_with(&a, H264, true, None, Transport::Direct), ["Bia couldn't connect.", "Ana couldn't connect directly. Switch to Server so they can watch."]);
        assert_eq!(texts(&a, H264, true), ["Bia, Ana couldn't connect."]);
        assert!(texts_with(&a, H264, false, None, Transport::Direct).is_empty(), "only while streaming");
    }

    #[test]
    fn auto_picks_from_what_no_viewer_lacks() {
        assert_eq!(allowed_codecs(&[Av1, H264], None), [Av1, H264], "no count yet");
        let a = Advice { blocked: vec![blocked(Av1, &["Dalua"])], ..Advice::default() };
        assert_eq!(allowed_codecs(&[Av1, H265, H264], Some(&a)), [H265, H264]);
    }

    #[test]
    fn auto_on_air_below_what_everyone_decodes_switches_back_by_itself() {
        let a = Advice { best_common: Some(Av1), ..Advice::default() };
        assert_eq!(texts_with(&a, H264, true, Some(Av1), Transport::Server), ["Everyone decodes AV1 again: Auto switches back within a minute."]);
        assert_eq!(texts(&a, H264, true), ["Everyone decodes AV1, more efficient than H.264."], "chosen by hand");
        let h265 = Advice { best_common: Some(H265), blocked: vec![blocked(Av1, &["Dalua"])], ..Advice::default() };
        assert_eq!(texts_with(&h265, H264, true, Some(H265), Transport::Server)[0], "Everyone decodes H.265 again: Auto switches back within a minute.", "auto goes up to H.265");
    }
}
