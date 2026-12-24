//! FFmpeg's control channel (live-bitrate spec 2, 5.2; issue #76): the app listens on loopback,
//! FFmpeg connects at start (`-control`), and each `bitrate <kbps>` line is answered `ok bitrate
//! <kbps>` once the encoder took it, or `error <reason>`. One command in flight at a time; a newer
//! one replaces any still waiting (the `watch`), since only the latest bitrate matters.
//!
//! The media hub's coalesced keyframe requests go as `keyframe` lines. The FFmpeg built before that
//! command exists answers `error`: that means "no support", for the rest of the run, and nothing
//! else; the GOP's keyframes (every 2 s) serve the Viewers. A keyframe asked while FFmpeg hasn't
//! connected yet is dropped for the same reason.
use super::Status;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpListener;
use tokio::net::tcp::OwnedReadHalf;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

/// How long FFmpeg has to answer a command, and to connect once a command waits for it.
pub const WAIT: Duration = Duration::from_secs(5);
/// How long it has to answer a keyframe: setting a flag takes no time, so a longer silence is a
/// FFmpeg that doesn't take the command.
const KEYFRAME_WAIT: Duration = Duration::from_secs(1);
/// Keyframes in a row left without an answer before it is taken for an encoder that never answers one
/// (like `bitrate` on some): one slow answer doesn't turn the Viewers' joins back to the GOP's.
const SILENT_LIMIT: usize = 3;

enum Command {
    Bitrate,
    Keyframe,
}

/// The next answer line, past those of the `late` keyframes, whose wait ended without one: FFmpeg takes
/// one command after the other, so a line that answers a keyframe (`ok keyframe`, `error encoder`, or
/// `error unknown command`, the build before the command) is theirs first, and no refused bitrate to
/// Restart for. None: the channel closed; Err: no answer in `wait`.
async fn answer(lines: &mut Lines<BufReader<OwnedReadHalf>>, wait: Duration, late: &mut usize) -> Result<Option<String>, ()> {
    loop {
        match timeout(wait, lines.next_line()).await {
            Ok(Ok(Some(line))) if *late > 0 && matches!(line.as_str(), "ok keyframe" | "error encoder" | "error unknown command") => *late -= 1,
            Ok(Ok(line)) => return Ok(line),
            Ok(Err(_)) => return Ok(None),
            Err(_) => return Err(()),
        }
    }
}

/// Serves one FFmpeg run. A failure (no channel, no answer in `wait`, an `error`) of a bitrate goes
/// out as `BitrateFailed` and ends the task: the session Restarts the stream. FFmpeg closing the
/// channel ends it quietly; that is FFmpeg exiting, and the run's end says how. FFmpeg may connect
/// late (a slow encoder start): the channel waits for it, and only a command that finds it still
/// missing after `wait` fails.
pub async fn serve(listener: TcpListener, mut bitrate: watch::Receiver<u32>, mut keyframes: watch::Receiver<u64>, status: mpsc::UnboundedSender<Status>, wait: Duration) {
    let failed = |reason: String| {
        let _ = status.send(Status::BitrateFailed(reason));
    };
    let mut waiting = false; // a command came before FFmpeg connected
    let accepted = loop {
        tokio::select! {
            r = listener.accept() => break r,
            r = bitrate.changed() => {
                if r.is_err() {
                    return;
                }
                waiting = true;
                match timeout(wait, listener.accept()).await {
                    Ok(r) => break r,
                    Err(_) => return failed("no control channel".into()),
                }
            }
            // Nothing to ask yet: the GOP's keyframes serve until FFmpeg connects.
            r = keyframes.changed() => {
                if r.is_err() {
                    return;
                }
            }
        }
    };
    let Ok((stream, _)) = accepted else { return failed("no control channel".into()) };
    drop(listener);
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    let (mut keyframe_ok, mut silent, mut late) = (true, 0usize, 0usize);
    loop {
        let command = if std::mem::take(&mut waiting) {
            Command::Bitrate
        } else {
            tokio::select! {
                r = bitrate.changed() => if r.is_ok() { Command::Bitrate } else { return },
                r = keyframes.changed() => if r.is_ok() { Command::Keyframe } else { return },
            }
        };
        match command {
            Command::Bitrate => {
                let kbps = *bitrate.borrow_and_update();
                if write.write_all(format!("bitrate {kbps}\n").as_bytes()).await.is_err() {
                    return;
                }
                match answer(&mut lines, wait, &mut late).await {
                    Ok(Some(line)) if line == format!("ok bitrate {kbps}") => {
                        let _ = status.send(Status::Bitrate(kbps));
                    }
                    Ok(Some(line)) => return failed(line.chars().take(200).collect()),
                    Ok(None) => return,
                    Err(()) => return failed(format!("no answer in {} s", wait.as_secs_f64())),
                }
            }
            Command::Keyframe => {
                keyframes.borrow_and_update();
                if !keyframe_ok {
                    continue;
                }
                if write.write_all(b"keyframe\n").await.is_err() {
                    return;
                }
                // Any answer says whether FFmpeg makes keyframes, a late one's too: then this one's is late.
                match answer(&mut lines, KEYFRAME_WAIT.min(wait), &mut 0).await {
                    Ok(Some(line)) if line.starts_with("error") => keyframe_ok = false,
                    Ok(Some(_)) => silent = 0,
                    Ok(None) => return,
                    // Its answer may still come: a bitrate's wait skips it.
                    Err(()) => {
                        late += 1;
                        silent += 1;
                        keyframe_ok = silent < SILENT_LIMIT;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpStream;

    const TEST_WAIT: Duration = Duration::from_millis(300);

    type Channel = (watch::Sender<u32>, watch::Sender<u64>, mpsc::UnboundedReceiver<Status>, BufReader<TcpStream>, tokio::task::JoinHandle<()>);

    /// The channel's task on a fresh listener, and FFmpeg's end of it.
    async fn channel() -> Channel {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (bitrate, rx) = watch::channel(8000);
        let (keyframes, asked) = watch::channel(0);
        let (status, statuses) = mpsc::unbounded_channel();
        let task = tokio::spawn(serve(listener, rx, asked, status, TEST_WAIT));
        let ffmpeg = BufReader::new(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
        // The channel has accepted it: a keyframe asked before is dropped, by design.
        tokio::time::sleep(Duration::from_millis(50)).await;
        (bitrate, keyframes, statuses, ffmpeg, task)
    }

    async fn command(ffmpeg: &mut BufReader<TcpStream>) -> String {
        let mut line = String::new();
        ffmpeg.read_line(&mut line).await.unwrap();
        line
    }

    fn ask(keyframes: &watch::Sender<u64>) {
        keyframes.send_modify(|n| *n += 1);
    }

    #[tokio::test]
    async fn an_ok_is_the_bitrate_on_air() {
        let (bitrate, _keyframes, mut statuses, mut ffmpeg, _task) = channel().await;
        bitrate.send_replace(6000);
        assert_eq!(command(&mut ffmpeg).await, "bitrate 6000\n");
        ffmpeg.get_mut().write_all(b"ok bitrate 6000\n").await.unwrap();
        assert!(matches!(statuses.recv().await, Some(Status::Bitrate(6000))));
    }

    #[tokio::test]
    async fn an_error_or_silence_fails_and_ends_the_channel() {
        let (bitrate, _keyframes, mut statuses, mut ffmpeg, task) = channel().await;
        bitrate.send_replace(20000);
        command(&mut ffmpeg).await;
        ffmpeg.get_mut().write_all(b"error out of range\n").await.unwrap();
        assert!(matches!(statuses.recv().await, Some(Status::BitrateFailed(e)) if e == "error out of range"));
        task.await.unwrap();

        let (bitrate, _keyframes, mut statuses, mut ffmpeg, task) = channel().await;
        bitrate.send_replace(6000);
        command(&mut ffmpeg).await;
        assert!(matches!(statuses.recv().await, Some(Status::BitrateFailed(e)) if e == "no answer in 0.3 s"));
        task.await.unwrap();
    }

    #[tokio::test]
    async fn a_newer_bitrate_replaces_one_still_waiting() {
        let (bitrate, _keyframes, mut statuses, mut ffmpeg, _task) = channel().await;
        bitrate.send_replace(6000);
        assert_eq!(command(&mut ffmpeg).await, "bitrate 6000\n");
        bitrate.send_replace(5000);
        bitrate.send_replace(4500);
        ffmpeg.get_mut().write_all(b"ok bitrate 6000\n").await.unwrap();
        assert_eq!(command(&mut ffmpeg).await, "bitrate 4500\n", "one in flight; 5000 never goes");
        ffmpeg.get_mut().write_all(b"ok bitrate 4500\n").await.unwrap();
        assert!(matches!(statuses.recv().await, Some(Status::Bitrate(6000))));
        assert!(matches!(statuses.recv().await, Some(Status::Bitrate(4500))));
    }

    #[tokio::test]
    async fn ffmpeg_connecting_late_still_gets_the_channel_and_a_command_that_waited() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (bitrate, rx) = watch::channel(8000);
        let (_keyframes, asked) = watch::channel(0);
        let (status, mut statuses) = mpsc::unbounded_channel();
        let _task = tokio::spawn(serve(listener, rx, asked, status, TEST_WAIT));
        tokio::time::sleep(TEST_WAIT * 2).await; // a slow encoder start
        let mut ffmpeg = BufReader::new(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
        bitrate.send_replace(6000);
        assert_eq!(command(&mut ffmpeg).await, "bitrate 6000\n");
        ffmpeg.get_mut().write_all(b"ok bitrate 6000\n").await.unwrap();
        assert!(matches!(statuses.recv().await, Some(Status::Bitrate(6000))));

        // A command before the connection waits for it.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (bitrate, rx) = watch::channel(8000);
        let (_keyframes, asked) = watch::channel(0);
        let (status, mut statuses) = mpsc::unbounded_channel();
        let _task = tokio::spawn(serve(listener, rx, asked, status, TEST_WAIT));
        bitrate.send_replace(5000);
        tokio::time::sleep(TEST_WAIT / 3).await;
        let mut ffmpeg = BufReader::new(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
        assert_eq!(command(&mut ffmpeg).await, "bitrate 5000\n");
        ffmpeg.get_mut().write_all(b"ok bitrate 5000\n").await.unwrap();
        assert!(matches!(statuses.recv().await, Some(Status::Bitrate(5000))));
    }

    #[tokio::test]
    async fn without_a_connection_a_change_fails_and_ffmpeg_closing_is_quiet() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (bitrate, rx) = watch::channel(8000);
        let (_keyframes, asked) = watch::channel(0);
        let (status, mut statuses) = mpsc::unbounded_channel();
        let task = tokio::spawn(serve(listener, rx, asked, status, TEST_WAIT));
        tokio::time::sleep(TEST_WAIT * 2).await;
        bitrate.send_replace(6000);
        assert!(matches!(statuses.recv().await, Some(Status::BitrateFailed(e)) if e == "no control channel"), "a command waits `wait` for it, no longer");
        task.await.unwrap();

        let (bitrate, _keyframes, mut statuses, mut ffmpeg, task) = channel().await;
        bitrate.send_replace(6000);
        command(&mut ffmpeg).await;
        drop(ffmpeg);
        task.await.unwrap();
        assert!(statuses.try_recv().is_err(), "FFmpeg exiting is the run's end, not a failed bitrate");
    }

    #[tokio::test]
    async fn a_keyframe_request_is_a_keyframe_line_and_its_ok_changes_nothing() {
        let (bitrate, keyframes, mut statuses, mut ffmpeg, task) = channel().await;
        ask(&keyframes);
        assert_eq!(command(&mut ffmpeg).await, "keyframe\n");
        ffmpeg.get_mut().write_all(b"ok keyframe\n").await.unwrap();
        ask(&keyframes);
        assert_eq!(command(&mut ffmpeg).await, "keyframe\n", "asked again, asked again");
        ffmpeg.get_mut().write_all(b"ok keyframe\n").await.unwrap();
        // The bitrate still goes, and what it answers is the bitrate's.
        bitrate.send_replace(6000);
        assert_eq!(command(&mut ffmpeg).await, "bitrate 6000\n");
        ffmpeg.get_mut().write_all(b"ok bitrate 6000\n").await.unwrap();
        assert!(matches!(statuses.recv().await, Some(Status::Bitrate(6000))));
        assert!(!task.is_finished());
    }

    /// The FFmpeg pinned before the command exists answers `error`: no support, and no failure.
    #[tokio::test]
    async fn an_ffmpeg_that_answers_error_to_keyframe_is_not_asked_again_and_nothing_breaks() {
        let (bitrate, keyframes, mut statuses, mut ffmpeg, task) = channel().await;
        ask(&keyframes);
        assert_eq!(command(&mut ffmpeg).await, "keyframe\n");
        ffmpeg.get_mut().write_all(b"error unknown command\n").await.unwrap();
        ask(&keyframes);
        ask(&keyframes);
        // Not asked again: the next line FFmpeg gets is the bitrate's.
        bitrate.send_replace(6000);
        assert_eq!(command(&mut ffmpeg).await, "bitrate 6000\n", "no keyframe line in between");
        ffmpeg.get_mut().write_all(b"ok bitrate 6000\n").await.unwrap();
        assert!(matches!(statuses.recv().await, Some(Status::Bitrate(6000))));
        assert!(statuses.try_recv().is_err(), "no BitrateFailed, nothing restarts");
        assert!(!task.is_finished(), "the channel stays");
    }

    #[tokio::test]
    async fn a_keyframe_asked_before_ffmpeg_connects_is_dropped_and_a_late_answer_is_not_the_bitrates() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (bitrate, rx) = watch::channel(8000);
        let (keyframes, asked) = watch::channel(0);
        let (status, mut statuses) = mpsc::unbounded_channel();
        let _task = tokio::spawn(serve(listener, rx, asked, status, TEST_WAIT));
        ask(&keyframes);
        tokio::time::sleep(TEST_WAIT / 3).await;
        let mut ffmpeg = BufReader::new(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
        tokio::time::sleep(Duration::from_millis(50)).await;
        // The one asked before it connected is not sent when it does: the first line is the next command's.
        ask(&keyframes);
        assert_eq!(command(&mut ffmpeg).await, "keyframe\n");
        // Silence is not "no support": the next keyframe is asked, and the answer of the first, late,
        // is not taken for the bitrate's.
        tokio::time::sleep(KEYFRAME_WAIT.min(TEST_WAIT) + Duration::from_millis(100)).await;
        ask(&keyframes);
        assert_eq!(command(&mut ffmpeg).await, "keyframe\n", "one slow answer doesn't end the keyframes");
        ffmpeg.get_mut().write_all(b"ok keyframe\n").await.unwrap();
        ffmpeg.get_mut().write_all(b"error unknown command\n").await.unwrap();
        bitrate.send_replace(6000);
        assert_eq!(command(&mut ffmpeg).await, "bitrate 6000\n");
        ffmpeg.get_mut().write_all(b"ok bitrate 6000\n").await.unwrap();
        assert!(matches!(statuses.recv().await, Some(Status::Bitrate(6000))), "the late `error` was the keyframe's");
    }

    /// `error encoder` answers both commands: with a keyframe still to be answered it is the keyframe's, and
    /// only the next one is the bitrate's.
    #[tokio::test]
    async fn a_late_error_encoder_is_the_keyframe_s_and_the_bitrate_s_own_still_fails() {
        let (bitrate, keyframes, mut statuses, mut ffmpeg, _task) = channel().await;
        ask(&keyframes);
        assert_eq!(command(&mut ffmpeg).await, "keyframe\n");
        tokio::time::sleep(KEYFRAME_WAIT.min(TEST_WAIT) + Duration::from_millis(100)).await;
        bitrate.send_replace(6000);
        assert_eq!(command(&mut ffmpeg).await, "bitrate 6000\n");
        ffmpeg.get_mut().write_all(b"error encoder\nok bitrate 6000\n").await.unwrap();
        let taken = statuses.recv().await;
        assert!(matches!(taken, Some(Status::Bitrate(6000))), "no Restart: {taken:?}");
        bitrate.send_replace(7000);
        assert_eq!(command(&mut ffmpeg).await, "bitrate 7000\n");
        ffmpeg.get_mut().write_all(b"error encoder\n").await.unwrap();
        let failed = statuses.recv().await;
        assert!(matches!(failed, Some(Status::BitrateFailed(ref e)) if e == "error encoder"), "{failed:?}");
    }

    /// A keyframe left without an answer must not make a bitrate's own `error` look like its answer.
    #[tokio::test]
    async fn a_bitrate_s_error_after_an_unanswered_keyframe_is_the_bitrate_s_own() {
        let (bitrate, keyframes, mut statuses, mut ffmpeg, _task) = channel().await;
        ask(&keyframes);
        assert_eq!(command(&mut ffmpeg).await, "keyframe\n");
        // No answer: the keyframe's wait ends.
        tokio::time::sleep(KEYFRAME_WAIT.min(TEST_WAIT) + Duration::from_millis(100)).await;
        bitrate.send_replace(20000);
        assert_eq!(command(&mut ffmpeg).await, "bitrate 20000\n");
        ffmpeg.get_mut().write_all(b"error out of range\n").await.unwrap();
        // At once, with its own reason: not "no answer" after the wait.
        let failed = tokio::time::timeout(TEST_WAIT / 2, statuses.recv()).await.expect("answered in time");
        assert!(matches!(failed, Some(Status::BitrateFailed(ref e)) if e == "error out of range"), "{failed:?}");
    }
}
