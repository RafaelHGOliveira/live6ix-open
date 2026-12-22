# The App runs unelevated

Up to 0.8.0 a release build asked for administrator rights at every launch, as live6ix's does (its ADR 0009), for one thing: the REALTIME GPU scheduling class for FFmpeg. This App isn't live6ix's: the same process answers HTTP, WebSocket, SDP, STUN, DTLS and SCTP from anyone who finds its ports, and runs an `ffmpeg.exe` from a folder any program of the user can write to. A bug in any of those parsers would have handed over the PC, not the user's account.

From the version after 0.8.0 the App asks for nothing and FFmpeg gets the HIGH class, which Windows grants unelevated.

The cost: when a game holds the GPU at 100 %, the capture can wait behind it. live6ix chose elevation after a 1440p90 Live in a game dropped to 25 to 42 fps in motion, and FFmpeg already had HIGH by then (since 2026-10-08, five days before). Whether REALTIME fixed it was judged by use, never measured. A Broadcaster who needs REALTIME can run the App as administrator: it still asks for that class then. If that turns out to be common, the answer is a small elevated helper that only sets the class, not an elevated App.
