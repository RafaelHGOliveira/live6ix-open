# Third-party licenses in the stack and what each license option allows

Research for [#8](https://github.com/RafaelHGOliveira/live6ix-local/issues/8), feeding #4 (license), #13 (codec and encoder scope) and #14 (code reuse). Researched 2026-11-29 against the stack of the private `live6ix` repo (read only), since live6ix-local has no code yet.

This is a reading of license texts and of what their stewards publish, not legal advice. Where the texts leave room, the report says so and names the readings that differ.

## Summary

Rafael's provisional choice is PolyForm Noncommercial 1.0.0 (PNC). Verdicts for each component under PNC:

| Component | License | Under PNC |
| --- | --- | --- |
| FFmpeg, GPL v3 build with `libx264`, run as a separate `ffmpeg.exe` | GPL-3.0-or-later | **Compatible, with conditions.** Works only as a separate program (an "aggregate"), with a written carve-out so that PNC never covers `ffmpeg.exe`, plus a full Corresponding Source offer. Shipping it as a separate file is the safer reading. Embedding its bytes inside the PNC exe is the reading where interpretations differ. Linking FFmpeg's libraries into the PNC code would not be compatible. |
| FFmpeg, LGPL build (no `libx264`) | LGPL-2.1-or-later | **Compatible, with conditions:** the same separate-program terms, plus source and notices. It loses the CPU H.264 encoder. |
| OpenH264 (Cisco binary) | BSD-2-Clause, plus Cisco's patent coverage | **Compatible, with conditions:** Cisco's patent coverage applies only if the binary is downloaded separately from Cisco and the user can turn it off. |
| NVENC, AMF and QSV (headers and dispatcher) | MIT | Compatible as is. Notices only. No codec patent license comes with them. |
| SVT-AV1 / rav1e | BSD-3-Clause-Clear / BSD-2-Clause, plus the AOMedia Patent License 1.0 | Compatible as is. Notices, and the AOM patent license text goes in the documentation. |
| `x264` commercial license | Negotiated with VideoLAN | Possible, but terms and price are not published. |
| MediaMTX v1.21.1 | MIT | **Compatible as is** as a separate program. Its 98 Go modules are permissive, except `filepath-securejoin`, which is partly MPL-2.0 (file-level copyleft that is satisfied by source availability). |
| Slint 1.18 | GPL-3.0 / Royalty-free 2.0 / commercial | **Compatible, with conditions,** under the Royalty-free License 2.0 only: show the `AboutSlint` widget or the "Made with Slint" badge. Slint's GPLv3 option is **not compatible** with a PNC app. |
| Rust crates (588 in `app/Cargo.lock`, 168 in `app-core/Cargo.lock`) | MIT, Apache-2.0, BSD, ISC, Zlib, BSL-1.0, Unicode-3.0, CDLA-Permissive-2.0, Slint's three | **Compatible as is.** No mandatory copyleft. Two crates offer LGPL only as one alternative among MIT and Apache. You must ship a notices file. |
| Fonts | None shipped on Windows | Compatible. The Card uses Segoe UI from the system. Slint's embedded Inter (OFL-1.1-RFN) is compiled only for wasm and QNX. |
| Icons and images | live6ix's own logo and favicons; Slint's badge is CC-BY-ND-4.0 | Compatible, provided the logo is Rafael's own work (not verified). The badge keeps its own license and must not be modified. |

The one constraint that decides the most: GPL section 5 calls a compilation an aggregate only if the compilation "and its resulting copyright are not used to limit the access or legal rights of the compilation's users beyond what the individual works permit". PNC, Strict, BSL and a custom license therefore all need the same carve-out for `ffmpeg.exe` (and for `mediamtx.exe` and Slint's badge as a matter of notice). None of them can attach its noncommercial or no-redistribution terms to the FFmpeg part. Users must keep the right to copy, modify and sell `ffmpeg.exe` itself.

Two findings bear on #4 beyond third-party components:

1. **PNC permits redistribution and modification for noncommercial purposes** ([Distribution License, Changes and New Works License](https://polyformproject.org/licenses/noncommercial/1.0.0)). It does not match "may not redistribute". Only Strict forbids redistribution.
2. Under GitHub's ToS D.6, contributions arrive under the repository's license unless a CLA supersedes it. **Under Strict, Rafael would receive contributions under terms that forbid him to change or distribute them.**

## 1. FFmpeg

### What live6ix ships

- **The build.** It is FFmpeg n9.0.2 plus two patches: `gfxcapture` `dup_frames`, now in FFmpeg master, and live6ix's own `-control` bitrate channel. It is configured with `--enable-gpl --enable-version3` and statically links `libx264`, `libopus`, nv-codec-headers, AMF headers and the libvpl dispatcher. The build fails unless configure reports "GPL version 3 or later" (`/root/src/live6ix/app/ffmpeg/build.sh`; ADR `/root/src/live6ix/docs/adr/0010-own-minimal-ffmpeg-build-on-windows.md`). `LICENSE.txt` next to the binary carries the GPL v3 text and the notices of the linked libraries.
- **The embedding.** Release builds of the app hold `ffmpeg.exe` as bytes (`include_bytes!` in `app/src/bundled.rs`). On first run the app writes them to `%LOCALAPPDATA%\screen-share\ffmpeg-<size>.exe` (`app/src/main.rs`) and runs that file as a child process.
- **The communication.** Command-line arguments, WAV audio on stdin, `-progress` on stdout (`app/src/transmitter/process.rs`, `args.rs`), and a line-based text channel over local TCP added by the `-control` patch (`bitrate 6000` / `ok bitrate 6000`, `app/src/transmitter/control.rs`, `app/ffmpeg/control-bitrate.patch`). MediaMTX is embedded and spawned the same way.
- **The source offer today.** The source and dependency tarballs are mirrored on Rafael's VPS (`app/ffmpeg/sources.txt`; README "License"). A local-only product cannot keep that mirror (see "Corresponding Source" below).
- **The Mac.** It uses an LGPL 2.1 build.

### Is it an aggregate?

The text of [GPLv3 section 5](https://www.gnu.org/licenses/gpl-3.0.html#section5), last paragraph:

> A compilation of a covered work with other separate and independent works, which are not by their nature extensions of the covered work, and which are not combined with it such as to form a larger program, in or on a volume of a storage or distribution medium, is called an "aggregate" if the compilation and its resulting copyright are not used to limit the access or legal rights of the compilation's users beyond what the individual works permit. Inclusion of a covered work in an aggregate does not cause this License to apply to the other parts of the aggregate.

What the FSF's [GPL FAQ](https://www.gnu.org/licenses/gpl-faq.html) says:

- [MereAggregation](https://www.gnu.org/licenses/gpl-faq.html#MereAggregation):
  - An aggregate may include nonfree programs. "The only condition is that you cannot release the aggregate under a license that prohibits users from exercising rights that each program's individual license would grant them."
  - The line between two programs and one depends on "the mechanism of communication (exec, pipes, rpc, function calls within a shared address space, etc.) and the semantics of the communication".
  - "pipes, sockets and command-line arguments are communication mechanisms normally used between two separate programs". That holds unless the semantics are "intimate enough, exchanging complex internal data structures".
  - Also: "If the modules are included in the same executable file, they are definitely combined in one program."
- [GPLPlugins](https://www.gnu.org/licenses/gpl-faq.html#GPLPlugins): "A main program that uses simple fork and exec to invoke plug-ins and does not establish intimate communication between them results in the plug-ins being a separate program."
- [GPLInProprietarySystem](https://www.gnu.org/licenses/gpl-faq.html#GPLInProprietarySystem): you may distribute GPL software "alongside" a nonfree system if they "communicate at arms length". Part of the test "is simply one of form: how you describe what you are doing". Users must "clearly understand the free status of the GPL-covered software", as "a free program plus another program, side by side", not "part of" the proprietary system.
- [AggregateContainers](https://www.gnu.org/licenses/gpl-faq.html#AggregateContainers): asked whether "the fact that the code is in one or more containers" affects whether two pieces of software form a single work, the FAQ answers "No, the analysis ... is unchanged by the involvement of containers."
- [GPLCompatInstaller](https://www.gnu.org/licenses/gpl-faq.html#GPLCompatInstaller): "The installer and the files it installs are separate works."

How live6ix's design reads against those entries:

- **Mechanism: separate.** exec, pipes, arguments and a local socket are all on the FAQ's "separate programs" list.
- **Semantics: probably separate.** The data exchanged is standard media (WAV), FFmpeg's documented progress output and one-line text commands. These are not "complex internal data structures". One caveat: the `-control` channel exists only in live6ix's patched FFmpeg and was written for this app. It is still a small text protocol that any program could drive, and the patch is documented in `ffmpeg.texi` like any other FFmpeg option.
- **Embedding the bytes: where readings differ.**
  - Reading A: the Rust exe is a container, or a self-extracting installer, for an unrelated file. AggregateContainers and GPLCompatInstaller support this. FFmpeg's code is never loaded into the app's process; it runs only after being written out as its own file.
  - Reading B: the "same executable file" sentence of MereAggregation taken literally. Here one `.exe` file carries both.
  - The FAQ's sentence is written about modules linked to run together, not about a data blob. Still, the FSF has not addressed an embedded executable resource by name, and no court ruling on this pattern was found.
  - Shipping `ffmpeg.exe` as its own file (a zip, or an installer that drops two exes) sits squarely within Reading A and GPLCompatInstaller. Embedding relies on Reading A plus AggregateContainers.
- **The condition that matters most under PNC.** "Not used to limit ... beyond what the individual works permit" means the PNC grant must not cover the FFmpeg bytes. If `Live6ix.exe` is offered as "the software" under PNC with no carve-out, its noncommercial and no-sublicense terms would purport to cover the embedded FFmpeg copy too, and that is the case section 5 excludes. The ways to avoid it are documentary:
  - a `LICENSE` / `NOTICE` stating that `ffmpeg.exe` (embedded or not) is a separate program under GPL v3, is not covered by PNC, and may be extracted, copied, modified and sold under the GPL;
  - an About or licenses screen saying the same;
  - wording that describes "Live6ix, plus FFmpeg, side by side", per GPLInProprietarySystem.

  Under PNC, the app already writes `ffmpeg.exe` to a user-visible folder, so users can reach the file to exercise those rights.

### Can PNC coexist with the GPL obligations?

Yes, for an aggregate. The GPL covers `ffmpeg.exe` and PNC covers Rafael's code, and neither license reaches into the other.

- **Selling.** GPL users may sell copies of FFmpeg ([GPLv3 section 4](https://www.gnu.org/licenses/gpl-3.0.html#section4): "You may charge any price or no price"; FAQ [DoesTheGPLAllowMoney](https://www.gnu.org/licenses/gpl-faq.html#DoesTheGPLAllowMoney)). They may not sell Rafael's PNC code.
- **What does not coexist: GPL inside the PNC program.** If FFmpeg's libraries (`libavcodec` and the rest) built with `--enable-gpl` were linked into the PNC exe, the result would be one work that must be GPL as a whole ([GPLv3 section 5(c)](https://www.gnu.org/licenses/gpl-3.0.html#section5)). [Section 10](https://www.gnu.org/licenses/gpl-3.0.html#section10) adds: "You may not impose any further restrictions". The FAQ [NoMilitary](https://www.gnu.org/licenses/gpl-faq.html#NoMilitary) says a noncommercial restriction on GPL code "can be removed by the user". The same applies to Slint under its GPL option (section 4).
- **Rafael's own FFmpeg patches are GPL.** `control-bitrate.patch` modifies FFmpeg. Conveying it, in source or built into the binary, falls under section 5: it must be under the GPL, and the modified files need "prominent notices stating that you modified it, and giving a relevant date" (5(a)). In live6ix-local these patch files cannot be PNC.

### What "Corresponding Source" requires

- **[Section 1](https://www.gnu.org/licenses/gpl-3.0.html#section1).** Corresponding Source is "all the source code needed to generate, install, and (for an executable work) run the object code and to modify the work, including scripts to control those activities". For live6ix's build that is:
  - the FFmpeg tarball at the exact commit, plus both patches;
  - the `x264`, `opus`, nv-codec-headers, AMF and libvpl sources (static linking puts them in the same binary);
  - `build.sh` with its configure line, and the scripts that unpack and patch.

  System libraries and "generally available free programs which are used unmodified" are excluded, for example the mingw-w64 toolchain and Debian packages.
- **Readings differ on build scripts.** One reading holds that `build.sh` and similar scripts must themselves be available under GPL terms, since section 6 requires conveying the Corresponding Source "under the terms of this License". Another treats them as separate works that only need to be provided. The conservative choice is to license the FFmpeg build scripts under the GPL, or under a GPL-compatible license such as MIT, not PNC.
- **[Section 6](https://www.gnu.org/licenses/gpl-3.0.html#section6), delivery options.** 6(d) fits a download: offer the binary "from a designated place" and "equivalent access to the Corresponding Source in the same way through the same place at no further charge". The source may sit on "a different server (operated by you or a third party)" with "clear directions next to the object code". You must keep it "available for as long as needed".
  - With nothing hosted by Rafael, the natural place is GitHub: the release that carries the exe also carries the source tarballs, or a GPL repo holds them. GitHub is then the third-party server. Keeping old releases' sources online remains Rafael's obligation.
  - The FAQ entries [SourceAndBinaryOnDifferentSites](https://www.gnu.org/licenses/gpl-faq.html#SourceAndBinaryOnDifferentSites) and [SourceInCVS](https://www.gnu.org/licenses/gpl-faq.html#SourceInCVS) cover the variants.
- **When friends copy the exe to each other.** Each of them conveys FFmpeg object code too. 6(c) (passing on a written offer) applies only "occasionally and noncommercially" and only if a 6(b) written offer came with the copy. A clear source URL in the bundled notices makes this practical; this report did not settle whether a URL alone meets 6(c).
- **Reproducibility.** The FAQ [MustSourceBuildToMatchExactHashOfBinary](https://www.gnu.org/licenses/gpl-faq.html#MustSourceBuildToMatchExactHashOfBinary) says an exact-hash rebuild is not required.
- **Installation Information** ([section 6](https://www.gnu.org/licenses/gpl-3.0.html#section6), the "User Product" paragraphs) applies to consumer devices. It does not apply to software downloaded to a general-purpose PC.

### FFmpeg's own checklist ([ffmpeg.org/legal.html](https://ffmpeg.org/legal.html))

- **License.** FFmpeg is LGPL 2.1 or later. "If those [GPL] parts get used the GPL applies to all of FFmpeg." It is "not available under any other licensing terms, especially not proprietary/commercial ones, not even in exchange for payment".
- **The checklist is for linking.** It is written "for LGPL compliance when linking against the FFmpeg libraries". Items that still matter for a separate `ffmpeg.exe`:
  - distribute the source "no matter if you modified it or not", matching the binary exactly;
  - ship a `changes.diff` and the configure line;
  - put the source "on the same webserver as the binary";
  - on every download page, note that the software uses FFmpeg under its license with a source link;
  - mention FFmpeg in the About box;
  - don't claim ownership of FFmpeg;
  - don't prohibit reverse engineering;
  - spell it "FFmpeg";
  - don't rename its files to obfuscated names (a prefix or suffix is fine; live6ix's `ffmpeg-<size>.exe` is a suffix);
  - repeat the items for every external library compiled in;
  - for an LGPL build, "Make sure your program is not using any GPL libraries (notably libx264)".
- **Patents.** For a private user "there is remarkably little reason to be concerned". For a commercial product, "the owners of the patents will come after their licensing fees". FFmpeg is a trademark of Fabrice Bellard.

## 2. Alternatives if the GPL is a problem

- **An LGPL FFmpeg build** (no `--enable-gpl`, so no `libx264`).
  - It keeps every GPU path live6ix uses: NVENC, AMF and QSV build without `--enable-gpl` or `--enable-nonfree`, because their headers and dispatcher are MIT (below).
  - It also keeps `gfxcapture`, `libopus` and the muxers.
  - It loses `libx264`, the CPU H.264 encoder that serves as the fallback on PCs without a usable GPU encoder.
  - Obligations: source plus notices, and the FFmpeg checklist above. As a separate exe it gives no relinking trouble.
- **OpenH264**
  - The source is BSD-2-Clause ([GitHub](https://github.com/cisco/openh264)). The encoder does only "Constrained Baseline Profile up to Level 5.2" ([README](https://github.com/cisco/openh264/blob/master/README.md)); latest release v2.7.0, 2026-10-22.
  - **Built from source:** you are "responsible for paying all applicable license fees" ([FAQ](https://www.openh264.org/faq.html)).
  - **Cisco's binary:** BSD licensed, and "licensed under Cisco's AVC/H.264 Patent Portfolio License from MPEG LA, at no cost to you" only if all of these hold ([BINARY_LICENSE.txt](https://www.openh264.org/BINARY_LICENSE.txt)):
    1. the binary "is separately downloaded to an end user's device, and not integrated into or combined with third party software prior to being downloaded";
    2. "The end user must have the ability to control (e.g., to enable, disable, or re-enable) the use";
    3. the text "OpenH264 Video Codec provided by Cisco Systems, Inc." is displayed where the user controls it;
    4. the license text is reproduced where licensing information is shown.
  - The FAQ adds that products "must download it at the time the product or project is installed". The patent notice covers "personal use of a consumer or other uses in which it does not receive remuneration", and warns that "broadcasters using AVC/H.264 in their service may be required to obtain a separate use license". Cisco does not guarantee coverage beyond the MPEG LA (now Via LA) pool.
  - **Consequences for live6ix-local:**
    - Cisco's DLL cannot be embedded in the exe. The app must download it from Cisco and offer a toggle, which sits against "no configuration".
    - FFmpeg would have to load it as a DLL, and the app must cope with the DLL not being downloaded yet. Not verified: whether FFmpeg's `libopenh264` wrapper starts without the DLL when linked against it.
- **GPU-only encoders**
  - The SDK pieces are permissive:
    - nv-codec-headers: MIT, per-header notice "Copyright (c) 2010-2026 NVIDIA Corporation" ([nvEncodeAPI.h](https://github.com/FFmpeg/nv-codec-headers/blob/master/include/ffnvcodec/nvEncodeAPI.h));
    - AMF: MIT ([LICENSE.txt](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/blob/master/LICENSE.txt));
    - libvpl: MIT ([intel/libvpl](https://github.com/intel/libvpl)).
  - They add notices only. AMF's license also states that AMD "does not provide a license or sublicense to any Intellectual Property Rights relating to any standards ... AVC/H.264; HEVC/H.265 ... you will pay any royalties due". Codec patents are not settled by the SDKs.
  - A GPU-only build leaves no fallback for a PC with no usable encoder, which goes against the v1 decision.
- **Other software encoders**
  - SVT-AV1: BSD-3-Clause-Clear ([LICENSE.md](https://gitlab.com/AOMediaCodec/SVT-AV1/-/blob/master/LICENSE.md)) plus the [Alliance for Open Media Patent License 1.0](https://gitlab.com/AOMediaCodec/SVT-AV1/-/blob/master/PATENTS.md). That license is royalty-free. Its conditions: the licensee "must make its Necessary Claims available under this License" and reproduce the license "in the documentation, legal notices, and/or other written materials". It terminates defensively on patent suits.
  - rav1e: BSD-2-Clause plus the same AOM patent file ([xiph/rav1e](https://github.com/xiph/rav1e)).
  - Both are LGPL- and PNC-compatible.
  - Two limits fall under #13, and neither was measured here: real-time AV1 software encoding is heavy on weak CPUs, and viewers' browsers must decode AV1.
  - `x264` has a commercial license: "contact x264licensing@videolan.org" ([VideoLAN](https://www.videolan.org/developers/x264.html)). The 2010 terms required giving modifications back ([x264-devel](https://mailman.videolan.org/pipermail/x264-devel/2010-July/007508.html)). Price and current terms are not published. **Not verified.** It would let `libx264` sit in an LGPL FFmpeg only if FFmpeg's own GPL wrapper code allows it; FFmpeg says it is not available under other terms, so this combination is doubtful.
- **Patent royalties for a free, noncommercial app.** Copyright licenses (PNC, GPL) do not settle these.
  - **H.264 / AVC, Via LA.** The [published schedule](https://www.via-la.com/licensing-programs/avc-h-264/) charges encoder and decoder "units": $0.00 for units 1 to 100,000 per year per legal entity, then $0.20, then $0.10, with a $9.75M cap. The page names no category for software given away free and no rule on who owes for a free download. It says the license agreement is "the only definitive and reliable statement". **Not verified** for this case.
  - **HEVC.** It has two pools (Access Advance and Via LA) plus independent holders. In 2016 HEVC Advance said software "fully executed in software on a general purpose CPU" and downloaded after the device's sale would be royalty-free ([Streaming Media](https://www.streamingmedia.com/Articles/News/Online-Video-News/HEVC-Advance-Makes-Some-Software-Royalty-Free-114938.aspx)). That would not cover a GPU encoder. Its current status in Access Advance's [2026 program documents](https://accessadvance.com/wp-content/uploads/2025/07/HEVC-Advance-Program-Overview-July-2026.pdf) was **not verified**.
  - **AV1.** AOMedia's license is royalty-free. [Sisvel's AV1 pool](https://sisvel.com/licensing-programmes/audio-and-video-coding-decoding/video-coding-platform-av1) charges per device (EUR 0.32 / 0.24 for display devices). At launch Sisvel said it would not charge for content or for software decoding, without ruling out software encoding ([Streaming Media](https://streamingmedia.com/Articles/News/Online-Video-News/No-Content-Royalties-in-Sisvel-VP9-AV1-Patent-Pools-130849.aspx)). **Not verified** for software encoders.
  - **Jurisdiction.** FFmpeg notes that enforceability depends on where you live ([legal.html](https://ffmpeg.org/legal.html)).

## 3. MediaMTX

- **License:** MIT ([bluenviron/mediamtx](https://github.com/bluenviron/mediamtx)). live6ix embeds v1.21.1 (`app/src/bundled.rs`) and spawns it as its own process; the latest release is v1.21.4.
- **Dependencies.** The [v1.21.1 go.mod](https://github.com/bluenviron/mediamtx/blob/v1.21.1/go.mod) lists 98 modules, direct and indirect. Licenses were checked through the GitHub license API, and module files where the API returned NOASSERTION: 52 MIT, 20 Apache-2.0, 19 BSD-3-Clause (counting `circl` and `gcfg`), 3 BSD-2-Clause (counting `gods`), 2 more MIT (`ssh_config`, `go-toml`), and:
  - `github.com/cyphar/filepath-securejoin` v0.6.1 is "BSD-3-Clause AND MPL-2.0" per file ([COPYING.md](https://github.com/cyphar/filepath-securejoin/blob/main/COPYING.md)). The MPL part is mostly `pathrs-lite`, which looks Linux-specific, but whether it ends up in a Windows binary was **not verified**. MPL-2.0 is file-level copyleft. Distributing a binary requires the MPL files' source to be "made available" and recipients told how to get it ([MPL-2.0 3.2](https://www.mozilla.org/MPL/2.0/)). A "Larger Work" may use any license (3.3). It reaches only through `go-git`, an indirect dependency.
  - `github.com/benburkert/openpgp`: the GitHub repo is gone. The module zip on proxy.golang.org has no license file, but its files carry BSD-style headers, and it is a fork of `golang.org/x/crypto/openpgp` (BSD-3).
- **Verdict.** Compatible with every option as a separate program. The binary needs MediaMTX's MIT notice and, strictly, the notices of its Go dependencies; whether MediaMTX's release archive includes them was not checked.

## 4. Slint 1.18

The license files ship in the crate (`slint-1.18.1/LICENSES/`) and in the [repo](https://github.com/slint-ui/slint/blob/master/LICENSE.md): "GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0".

- **GPLv3.** The combined work must be GPL: "While your software modules can remain under the MIT-license, the work as a whole must be licensed under the GPL" ([FAQ](https://github.com/slint-ui/slint/blob/master/FAQ.md#licensing)). **Not compatible** with PNC, Strict, a custom license or BSL. Compatible with GPL-3.0 and MIT.
- **[Royalty-free License 2.0](https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md)**
  - Grant: to "use, reproduce, make available, modify, display, perform, distribute the Software as part of a Desktop, Mobile, or Web Application". A Desktop Application is one "designed to run on a general-purpose computer (PC or notebook), typically installed and executed locally".
  - Attribution, one of:
    - (a) the [`AboutSlint`](https://docs.slint.dev/latest/docs/slint/reference/std-widgets/misc/aboutslint/) widget "in an 'About' screen or dialog that is accessible from the top level menu", or in the splash screen if there is no About screen;
    - (b) the [badge](https://github.com/slint-ui/slint/tree/master/logo/MadeWithSlint-logo-whitebg.png) "on a public webpage, preferably where the binaries of your Application can be downloaded from".
  - Limitations: no distributing Slint "alone and without integration into an Application"; no Embedded Systems; no distributing an Application "that exposes the APIs, in part or in total, of the Software"; no removing license notices from the source.
  - **Nothing in it restricts commercial use, source availability or third-party redistribution.** The FAQ, on a forked open-source app: "the person forking the application can choose to use Slint under any one of the licenses". Each forker gets the grant from SixtyFPS directly and owes their own attribution.
  - Modifications to Slint may be released "under any license of her choice" or not at all.
  - **Fits PNC** and every other option.
  - live6ix uses option (b): the comment in `app/Cargo.toml`, and `server/public/made-with-slint-*.svg` on the download page. Without Rafael hosting anything, the badge would go on the GitHub README or release page, which needs to count as "a public webpage" where binaries are downloaded (it plausibly does). Option (a) keeps the attribution inside the app.
- **Commercial (Slint Software 3.0).** Paid ([pricing](https://slint.dev/pricing)). It is needed only for embedded systems or to avoid the attribution, so it adds nothing for this app.
- **Contributions to Slint itself** are MIT-0 ([LICENSE.md](https://github.com/slint-ui/slint/blob/master/LICENSE.md)). That is irrelevant unless Rafael upstreams changes.

## 5. Rust crates

Source: `cargo metadata --offline --locked` on `/root/src/live6ix/app` and `app-core`. That lists every package in each lock for all targets, so it is a superset of what a Windows build links.

- **Counts.** `app`: 588 packages. 260 are `MIT OR Apache-2.0`, 127 MIT, and the rest are other permissive expressions. `app-core` (the lock without Slint): 168, the same picture.
- **Copyleft that is mandatory: none.** No GPL-only, LGPL-only, MPL or EPL crate. In detail:
  - The 13 Slint crates (`slint`, `i-slint-*`): the triple license (section 4).
  - `r-efi` 5.3.0 and 6.0.0: `MIT OR Apache-2.0 OR LGPL-2.1-or-later`. Pick MIT or Apache. It is a UEFI target crate and likely not linked on Windows.
- **Notice-bearing or unusual licenses**, all compatible with every option, each needing its text in a third-party notices file:
  - `Unicode-3.0`: 27 `icu_*` / `zerovec` style crates, plus `unicode-ident`.
  - `CDLA-Permissive-2.0`: `webpki-roots` (Mozilla's CA list as data). The license asks that its text accompany the data.
  - `BSL-1.0` (Boost): `clipboard-win`, `error-code`; `ryu` as one alternative. Boost exempts binaries from the notice.
  - `Zlib`: `foldhash`, `slotmap`, `zlib-rs`.
  - `ISC`: `libloading`, `rustls-webpki`, `untrusted`; `ring` is `Apache-2.0 AND ISC`.
  - BSD-2/3: `arrayref`, `subtle`, `tiny-skia`, `zstd`, `zstd-sys`, `bindgen`.
  - `Apache-2.0` only: `winit`, `glutin*`, `ab_glyph`, `unicode-linebreak` and others. Apache-2.0 4(d) requires passing on any `NOTICE` file.
- **Unlicensed entries:** only the two live6ix crates themselves (`live6ix`, `screen-share-core`).

## 6. Fonts, icons and other assets

- **Fonts: none shipped on Windows.**
  - The Card sets `font-family: "Segoe UI"` (`app-core/ui/main.slint`), the Windows system font, used through `software-renderer-systemfonts`.
  - The page CSS names `Inter, "Segoe UI Variable Text", ...` (`server/public/style.css`) but ships no font file; viewers use what their system has.
  - Slint embeds Inter (`OFL-1.1-RFN`, `i-slint-common-1.18.1/sharedfontique/Inter-VariableFont.ttf.license`), but only under `cfg(any(target_family = "wasm", target_os = "nto"))`.
  - `sctk-adwaita` bundles Cantarell (OFL) for Linux Wayland title bars only.
- **Icons and images.** `app/assets/livesix.ico` / `livesix.png`, `app-core/assets/livesix-256.png`, the favicons and `og.png` were added in live6ix's own commits. **Provenance not verified:** whether Rafael made them or derived them from licensed art. If they are his own, they can go under any option.
- **Slint badge.** The "Made with Slint" files are `CC-BY-ND-4.0`, Copyright SixtyFPS GmbH (Slint's [REUSE.toml](https://github.com/slint-ui/slint/blob/master/REUSE.toml)): they may be redistributed unmodified with credit. They keep that license inside a PNC repo, so the repo needs a per-file license note (REUSE-style or a notices file).

## 7. Platform and contribution terms

- **[GitHub ToS](https://docs.github.com/en/site-policy/github-terms/github-terms-of-service)**
  - D.5: "By setting your repositories to be viewed publicly, you agree to allow others to view and 'fork' your repositories", and grant "a nonexclusive, worldwide license to use, display, perform and reproduce (by forking) Your Content through the Service". So a public repo can always be viewed and forked on GitHub, whatever the license, including Strict. Forks outside GitHub, builds and distribution follow the repo license.
  - D.6: "Whenever you add Content to a repository containing notice of a license, you license that Content under the same terms ... If you have a separate agreement to license that Content under different terms, such as a contributor license agreement, that agreement will supersede." That is inbound=outbound by default.
- **PolyForm and a CLA.** Nothing in PNC or Strict forbids a CLA. PNC's "No Other Rights" says the terms do not "prevent the licensor from granting licenses to anyone else". PolyForm's own pages describe pairing its licenses with commercial licenses from the licensor ([Why adopt PolyForm](https://polyformproject.org/why-adopt-polyform), [PolyForm and open core](https://polyformproject.org/polyform-and-open-core)); a CLA is what makes that possible for contributed code. PolyForm publishes no CLA of its own (none was found).
  - [CLA Assistant](https://github.com/cla-assistant/cla-assistant) works with any CLA text stored as a Gist, signed from the pull request; it does not care which license the repo uses.
  - The [Apache ICLA](https://www.apache.org/licenses/contributor-agreements.html) grants the project a broad, perpetual, sublicensable copyright and patent license while "contributors retain full rights". It is written for the ASF, so another project would adapt it. This report did not machine-extract the PDF's wording; check the exact text before reuse.
- **A DCO** ([1.1](https://developercertificate.org/)) only certifies that the contributor has the right to submit the work "under the open source license indicated in the file". It grants no rights of its own, and the "open source" wording does not fit PNC or Strict (PolyForm licenses are not OSI open source). With a DCO or with nothing, D.6 makes each contribution arrive under the repo license.

The three contribution routes under each license option:

| | CLA | DCO | Nothing (GitHub D.6) |
| --- | --- | --- | --- |
| **PNC** | Rafael can use, relicense or sell contributions; contributors use the code under PNC like everyone else. | Contributions are PNC from the contributor to everyone, Rafael included. He could not use them commercially or relicense them later (for example to MIT, GPL or a paid license) without each contributor's consent. The DCO's "open source license" wording is off. | Same as DCO, without the provenance sign-off. |
| **Strict** | Needed in practice: the CLA must grant Rafael the right to change and distribute. | Contributions arrive under Strict, which grants no right to make changes or distribute. Read literally, Rafael could not ship a merged contribution. | Same problem as DCO. Making a change to send a PR is also outside a Strict user's license, unless GitHub D.5 forking covers it (it covers reproduction by forking, not modification). |
| **Custom Strict + contribution permission** | Simplest: the license lets users modify for the sole purpose of contributing, and the CLA gives Rafael rights in what they send. | Works only if the custom license itself has an inbound clause granting Rafael rights. That is drafting risk, with no steward. | Same as DCO. |
| **BSL 1.1** | The usual pairing (MariaDB, HashiCorp style): a CLA keeps the licensor able to sell commercial licenses. | Contributions are BSL from contributors, Change Date and all. | Same as DCO. |
| **GPL-3.0** | Optional; only needed to relicense later. | The common setup. Inbound=outbound GPL. | Fine (D.6). |
| **MIT** | Rarely needed. | Common. | Fine. |

## Verdict for each license option

"Third-party fit" means whether the stack above can ship under that option, with the conditions noted. "Constraint fit" checks Rafael's stated constraint ("people may contribute to my repo, but may not redistribute, sell or make money from it"), quoting each license text.

| Option | FFmpeg GPL (separate exe) | FFmpeg LGPL / OpenH264 / AV1 | MediaMTX | Slint | Crates / assets | Constraint fit |
| --- | --- | --- | --- | --- | --- | --- |
| **PolyForm NC 1.0.0** | With conditions: aggregate carve-out, Corresponding Source, GPL patches and build scripts outside PNC. Embedding is the contested reading. | With conditions (notices; Cisco's download rules) | Yes | Royalty-free 2.0 only | Yes, with notices | Blocks selling and commercial use. **Allows** noncommercial redistribution and modification ([text](https://polyformproject.org/licenses/noncommercial/1.0.0)). |
| **PolyForm Strict 1.0.0** | Same conditions. Stronger tension, since Strict forbids distribution and the carve-out must keep FFmpeg freely redistributable. Shipping it as a separate file is the cleaner fit. | Same | Yes | Royalty-free 2.0 only | Yes | Blocks redistribution, changes and commercial use ([text](https://polyformproject.org/licenses/strict/1.0.0)), but also blocks contributions unless a CLA or custom clause adds rights. GitHub forks remain possible under D.5. |
| **Custom "Strict + contribution permission"** | Same as Strict | Same | Yes | Royalty-free 2.0 only | Yes | Matches the stated constraint most closely, at the cost of an unstewarded, unreviewed license text (no SPDX id, no PolyForm review; PolyForm's [own LICENSE](https://github.com/polyformproject/polyform-licenses/blob/1.0.0/LICENSE.md) governs reuse of its text, not checked in detail). |
| **BSL 1.1** | Same conditions as PNC | Same | Yes | Royalty-free 2.0 (GPL too, after the Change Date if the Change License is GPL) | Yes | Allows copying, modifying, redistributing and "non-production use". The Licensor's covenant requires a Change Date at most four years out, converting each version to a GPL-compatible Change License ([text](https://mariadb.com/bsl11/)). A permanent ban on selling is not possible. Using the app for real streams is production use and needs an Additional Use Grant. |
| **GPL-3.0** | Yes, with no carve-out needed (FFmpeg could even be linked) | Yes | Yes | GPLv3 or Royalty-free | Yes (Apache-2.0, MPL-2.0 and the rest are GPLv3-compatible) | Allows selling and redistribution ([FAQ](https://www.gnu.org/licenses/gpl-faq.html#GPLCommercially)). Contradicts the constraint. |
| **MIT** | Yes (aggregate; MIT restricts nothing) | Yes | Yes | GPLv3 for the combined work, or Royalty-free | Yes | Allows everything. Contradicts the constraint. |

## Implications for tickets #4, #13 and #14

### #4 (license)

- The FFmpeg GPL / `libx264` question **does not force a license change**. PNC (or Strict, custom or BSL) can ship alongside a GPL `ffmpeg.exe` as an aggregate, provided:
  - the license text and README carve out `ffmpeg.exe` and its patches and build scripts (GPL), `mediamtx.exe` (MIT) and the Slint badge (CC-BY-ND);
  - Corresponding Source is published next to each release, on GitHub since nothing is self-hosted, for as long as that binary is offered;
  - the About screen and download page carry FFmpeg's and Slint's notices.
- Open points for Rafael:
  - Accept the embedded-bytes reading, or ship `ffmpeg.exe` as a separate file (zip or installer) to stay inside the least-contested reading.
  - Decide whether "may not redistribute" is a hard requirement: PNC allows noncommercial redistribution; only Strict and custom variants forbid it.
  - Pick the contribution terms. Under PNC without a CLA, contributions bind Rafael to noncommercial use and block a later relicense. Under Strict without a CLA or custom clause, contributions are unusable.
  - Under BSL, accept or reject the mandatory open-source conversion within four years.

### #13 (codec and encoder scope)

- Keeping `libx264` keeps the GPL build and its obligations. An LGPL build keeps all three GPU encoders but needs another CPU fallback for "anyone, no configuration":
  - OpenH264 via Cisco's binary: a separate download from Cisco, a user toggle and a display text; Constrained Baseline only.
  - OpenH264 built from source: patent fees become the distributor's question.
  - A software AV1 encoder (SVT-AV1 / rav1e): permissive, with the AOM patent license; CPU cost and viewer decode support are unmeasured.
- H.264 patent exposure for a free app distributed as a download is **not settled** by any source found. Via LA's schedule starts at 100,000 free units a year, but the agreement itself governs. GPU SDKs explicitly pass codec royalties to the developer.

### #14 (code reuse)

- If live6ix's FFmpeg build (`app/ffmpeg/`) is reused, the patches are GPL by nature, and the build scripts are safest under the GPL or MIT. They would live in live6ix-local under that license, not PNC, with section 5(a) modification notices.
- The `include_bytes!` embedding of FFmpeg and MediaMTX is the design point to confirm or replace (see #4).
- live6ix's current source offer depends on Rafael's VPS mirror; live6ix-local needs a GitHub-hosted equivalent.
- The Slint attribution moves from live6ix's download page to the GitHub page or to an `AboutSlint` screen.
- A third-party notices file has to be generated from `Cargo.lock` (Unicode-3.0, CDLA-Permissive-2.0, Apache NOTICE files) and from MediaMTX's dependencies.

## Not verified

- How the FSF, or a court, treats an executable embedded as bytes in another executable.
- Whether FFmpeg's build scripts must be GPL-licensed or only provided.
- Via LA's treatment of free software encoders, and the current HEVC Advance software exemption.
- Sisvel's position on software AV1 encoders.
- Whether a URL alone satisfies GPLv3 6(c) for friends passing the exe on.
- Whether `filepath-securejoin`'s MPL files reach a Windows MediaMTX binary.
- Whether MediaMTX's release archive includes its dependencies' notices.
- `x264`'s current commercial terms.
- The Apache ICLA's exact wording.
- The provenance of live6ix's logo.
- Whether FFmpeg's OpenH264 wrapper can start without Cisco's DLL present.
