//! FFmpeg's control channel (live-bitrate spec 2, 5.2): the app listens on loopback, FFmpeg connects
//! at start (`-control`), and each `bitrate <kbps>` line is answered `ok bitrate <kbps>` once the
//! encoder took it, or `error <reason>`. One command in flight at a time; a newer one replaces any
//! still waiting (the `watch`), since only the latest bitrate matters.
use super::Status;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

/// How long FFmpeg has to answer a command, and to connect once a command waits for it.
pub const WAIT: Duration = Duration::from_secs(5);

/// Serves one FFmpeg run. A failure (no channel, no answer in `wait`, an `error`) goes out as
/// `BitrateFailed` and ends the task: the session Restarts the stream. FFmpeg closing the channel
/// ends it quietly; that is FFmpeg exiting, and the run's end says how. FFmpeg may connect late (a
/// slow encoder start): the channel waits for it, and only a command that finds it still missing
/// after `wait` fails.
pub async fn serve(listener: TcpListener, mut bitrate: watch::Receiver<u32>, status: mpsc::UnboundedSender<Status>, wait: Duration) {
    let failed = |reason: String| {
        let _ = status.send(Status::BitrateFailed(reason));
    };
    let mut waiting = false; // a command came before FFmpeg connected
    let accepted = tokio::select! {
        r = listener.accept() => r,
        r = bitrate.changed() => {
            if r.is_err() {
                return;
            }
            waiting = true;
            match timeout(wait, listener.accept()).await {
                Ok(r) => r,
                Err(_) => return failed("no control channel".into()),
            }
        }
    };
    let Ok((stream, _)) = accepted else { return failed("no control channel".into()) };
    drop(listener);
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    while std::mem::take(&mut waiting) || bitrate.changed().await.is_ok() {
        let kbps = *bitrate.borrow_and_update();
        if write.write_all(format!("bitrate {kbps}\n").as_bytes()).await.is_err() {
            return;
        }
        match timeout(wait, lines.next_line()).await {
            Ok(Ok(Some(line))) if line == format!("ok bitrate {kbps}") => {
                let _ = status.send(Status::Bitrate(kbps));
            }
            Ok(Ok(Some(line))) => return failed(line.chars().take(200).collect()),
            Ok(_) => return,
            Err(_) => return failed(format!("no answer in {} s", wait.as_secs_f64())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpStream;

    const TEST_WAIT: Duration = Duration::from_millis(300);

    /// The channel's task on a fresh listener, and FFmpeg's end of it.
    async fn channel() -> (watch::Sender<u32>, mpsc::UnboundedReceiver<Status>, BufReader<TcpStream>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (bitrate, rx) = watch::channel(8000);
        let (status, statuses) = mpsc::unbounded_channel();
        let task = tokio::spawn(serve(listener, rx, status, TEST_WAIT));
        let ffmpeg = BufReader::new(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
        (bitrate, statuses, ffmpeg, task)
    }

    async fn command(ffmpeg: &mut BufReader<TcpStream>) -> String {
        let mut line = String::new();
        ffmpeg.read_line(&mut line).await.unwrap();
        line
    }

    #[tokio::test]
    async fn an_ok_is_the_bitrate_on_air() {
        let (bitrate, mut statuses, mut ffmpeg, _task) = channel().await;
        bitrate.send_replace(6000);
        assert_eq!(command(&mut ffmpeg).await, "bitrate 6000\n");
        ffmpeg.get_mut().write_all(b"ok bitrate 6000\n").await.unwrap();
        assert!(matches!(statuses.recv().await, Some(Status::Bitrate(6000))));
    }

    #[tokio::test]
    async fn an_error_or_silence_fails_and_ends_the_channel() {
        let (bitrate, mut statuses, mut ffmpeg, task) = channel().await;
        bitrate.send_replace(20000);
        command(&mut ffmpeg).await;
        ffmpeg.get_mut().write_all(b"error out of range\n").await.unwrap();
        assert!(matches!(statuses.recv().await, Some(Status::BitrateFailed(e)) if e == "error out of range"));
        task.await.unwrap();

        let (bitrate, mut statuses, mut ffmpeg, task) = channel().await;
        bitrate.send_replace(6000);
        command(&mut ffmpeg).await;
        assert!(matches!(statuses.recv().await, Some(Status::BitrateFailed(e)) if e == "no answer in 0.3 s"));
        task.await.unwrap();
    }

    #[tokio::test]
    async fn a_newer_bitrate_replaces_one_still_waiting() {
        let (bitrate, mut statuses, mut ffmpeg, _task) = channel().await;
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
        let (status, mut statuses) = mpsc::unbounded_channel();
        let _task = tokio::spawn(serve(listener, rx, status, TEST_WAIT));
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
        let (status, mut statuses) = mpsc::unbounded_channel();
        let _task = tokio::spawn(serve(listener, rx, status, TEST_WAIT));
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
        let (status, mut statuses) = mpsc::unbounded_channel();
        let task = tokio::spawn(serve(listener, rx, status, TEST_WAIT));
        tokio::time::sleep(TEST_WAIT * 2).await;
        bitrate.send_replace(6000);
        assert!(matches!(statuses.recv().await, Some(Status::BitrateFailed(e)) if e == "no control channel"), "a command waits `wait` for it, no longer");
        task.await.unwrap();

        let (bitrate, mut statuses, mut ffmpeg, task) = channel().await;
        bitrate.send_replace(6000);
        command(&mut ffmpeg).await;
        drop(ffmpeg);
        task.await.unwrap();
        assert!(statuses.try_recv().is_err(), "FFmpeg exiting is the run's end, not a failed bitrate");
    }
}
