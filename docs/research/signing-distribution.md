# Signing, distributing and updating a Windows exe with no server of our own

Research for [#7](https://github.com/RafaelHGOliveira/live6ix-local/issues/7), feeding [#15](https://github.com/RafaelHGOliveira/live6ix-local/issues/15) (packaging, signing, updates) and [#4](https://github.com/RafaelHGOliveira/live6ix-local/issues/4) (license). All pages were read on 2026-11-29 unless a different date is given. Prices are list prices as shown on that date, before Brazilian taxes (IOF) and exchange.

Context taken as given: the v1 Broadcaster may be non-technical (#2), only public, free, anonymous outside infrastructure is allowed (#3), and the license is provisionally PolyForm Noncommercial 1.0.0, which is not OSI-approved (the SPDX list 3.29.0 marks `PolyForm-Noncommercial-1.0.0` as `isOsiApproved: false`, [spdx.org/licenses/licenses.json](https://spdx.org/licenses/licenses.json)).

## Summary

**What Windows does to a new exe in 2026.** An unsigned exe gets "Windows protected your PC" and needs "More info, Run anyway". A signed exe from a new certificate still gets a SmartScreen prompt until reputation builds, but it shows the verified publisher name. EV certificates no longer skip that step: Microsoft removed that behavior in 2024. Only apps installed from the Microsoft Store skip SmartScreen entirely. On Windows 11 devices with Smart App Control on, unsigned code with no reputation is **blocked with no per-app bypass**, and that applies to every executable, including the ffmpeg.exe and mediamtx.exe that live6ix unpacks.

**Free and cheap signing, for an individual in Brazil with a non-OSI license:**

| Option | Available? | Cost per year | Publisher shown |
|---|---|---|---|
| Azure Artifact Signing | **No**: individuals must be in the US or Canada, and Brazil isn't on the organization list either | (USD 9.99/month if it were) | |
| SignPath Foundation | **No**: needs an OSI-approved license | free | "SignPath Foundation" |
| Certum Open Source Code Signing (cloud) | **Unverified** for a source-available project: Certum asks for "an ongoing open source project" and doesn't define it | EUR 49 (EUR 25 to renew) | "Open Source Developer, \<name\>" |
| Certum Standard Code Signing, individual | Yes | from EUR 209 (cloud) or EUR 169 (card set) | \<name\> |
| SSL.com IV code signing | Yes | USD 129, plus eSigner from USD 20/month or a USD 379 YubiKey | \<name\> |
| DigiCert code signing | Yes | from USD 696 | \<name\> |
| Microsoft Store, MSIX package | Yes: the individual account is free, and Microsoft signs the package | free | Store listing |

**Cheapest realistic paths to a non-scary install:**

1. **Microsoft Store (MSIX).** It's the only free route that removes SmartScreen, and Microsoft re-signs and hosts the package. Its costs are on the product side: MSIX packaging instead of a self-unpacking exe; live6ix's `requireAdministrator` (ADR 0009) maps to the restricted `allowElevation` capability, which Store review approves only "under strict criteria"; and whether a GPL FFmpeg can ship through the Store is a question for the third-party licenses ticket (#8). From the user's side it's a Store install, not a download from GitHub.
2. **Certum Open Source certificate, around EUR 49 a year**, if Certum accepts a PolyForm project (ask them before buying). Otherwise a Certum or SSL.com individual certificate, at about EUR 170 to 210 or USD 130 to 510 a year. Either way the first downloads still show a SmartScreen prompt, now naming the publisher, and it fades as downloads accumulate ("several weeks and hundreds of clean installs"). Smart App Control then lets the signed binaries run.
3. **Unsigned**: free, but SmartScreen warns on every new version and Smart App Control blocks the app outright on devices that have it on.

**What an OSI license (GPL-3.0 or MIT) would unlock:** free signing through SignPath Foundation (CI-built from public source, manual approval of each release, publisher shown as "SignPath Foundation"), and clear eligibility for Certum's EUR 49 open-source certificate. It would **not** unlock Azure Artifact Signing, which is blocked by country, not by license, and it changes nothing for winget, Scoop or the Store.

**Distribution and updates:** GitHub Releases has no bandwidth or total-size cap and allows up to 2 GiB per asset. winget and Scoop accept any license and a portable exe, and both point at GitHub Releases URLs. For updates, a signed manifest on GitHub Releases in the style of ADR 0008 can use `self_update` with its zipsign (Ed25519) feature. Velopack and axoupdater, as far as I could find, verify only hashes from the same host.

## 1. Code signing

### 1.1 CA/Browser Forum rules that apply to every certificate

- Since 2023-06-01, "CAs SHALL ensure that the Subscriber's Private Key is generated, stored, and used in a suitable Hardware Crypto Module": a USB token or a cloud HSM or signing service. No more `.pfx` files on disk. Source: Code Signing Baseline Requirements v3.11.0 (2026-06-16), [cabforum.org](https://cabforum.org/working-groups/code-signing/requirements/). Microsoft summarizes the same rule in [Code signing options](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options) (page dated 2026-10-29).
- A subscriber may be "a natural person or Legal Entity", so OV-level certificates for individuals exist. The CA vocabulary for them is IV, "Individual Validated". Same source.
- "For Code Signing Certificates issued on or after March 1st, 2026, the validity period MUST NOT exceed 460 days." Same source. In practice that means renewing and re-validating yearly. Sectigo states 459 days from 2026-02-23 ([sectigo.com](https://www.sectigo.com/ssl-certificates-tls/code-signing)).
- EV is for organizations only. Certum: "EV Code Signing certificates are issued only for organization – they cannot be issued for an individual" ([support.certum.eu](https://www.support.certum.eu/en/required-documents/)). Whether a Brazilian MEI or sole proprietorship would qualify as the organization: **not verified**. EV no longer helps with SmartScreen anyway (section 2).

### 1.2 Paid certificates an individual can buy (first-party price pages)

| CA | Product | Price read 2026-11-29 | Key storage |
|---|---|---|---|
| Certum | Open Source Code Signing in the Cloud | EUR 49.00 (renewal "code" EUR 25.00; card set EUR 69.00) | SimplySign cloud; 5000 signatures/month |
| Certum | Standard Code Signing in the Cloud / set | from EUR 209.00 / from EUR 169.00 | cloud / card |
| Certum | EV Code Signing | from EUR 379.00 (cloud) | organizations only |
| SSL.com | IV (Individual Validated) Code Signing | USD 129.00/yr (USD 96.75/yr on 5 years) | eSigner cloud (tiers from USD 20/month for 20 signings) or YubiKey +USD 379 |
| DigiCert | Code signing subscription | from USD 696/yr (EV USD 972/yr) | KeyLocker cloud or token |
| Sectigo | Code signing | "starts at USD 536.25 per year" on a 5-year plan | token |

Sources: [shop.certum.eu/code-signing.html](https://shop.certum.eu/code-signing.html), [Certum Open Source cloud](https://shop.certum.eu/open-source-code-signing-on-simplysign.html), [SSL.com IV](https://www.ssl.com/products/software-integrity/code-signing/iv/), [SSL.com eSigner pricing](https://www.ssl.com/guide/esigner-pricing/), [DigiCert](https://www.digicert.com/signing/code-signing-certificates), [Sectigo](https://www.sectigo.com/ssl-certificates-tls/code-signing). Microsoft's own range is "OV USD 150 to 300/year, EV USD 400+/year" ([Code signing options](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options)).

Identity checks for an individual: Certum wants an ID (automatic check, notary or photos) and a utility bill in the subscriber's name ([support.certum.eu](https://www.support.certum.eu/en/required-documents/)). SSL.com wants a government ID and a callback to a listed phone number ([ssl.com IV](https://www.ssl.com/products/software-integrity/code-signing/iv/)). None of these pages restricts the subscriber's country. Whether a Brazilian ID and utility bill pass their checks: **not verified**.

For CI signing (GitHub Actions), a cloud key (Certum SimplySign, SSL.com eSigner, DigiCert KeyLocker) fits better than a USB token. SimplySign needs a phone app to generate access codes, so whether it can be fully automated in CI is **not verified**.

### 1.3 Certum Open Source Code Signing

- Only for natural persons. The CN gets "Open Source Developer" and the O field is "Open Source Developer" ([support.certum.eu](https://www.support.certum.eu/en/required-documents/)).
- It needs "the website address of an ongoing open source project. The project must be publicly available and indicate clearly the subscriber's relationship with the project" (same page).
- No license is named and OSI isn't mentioned anywhere on the shop or documents pages. A source-available PolyForm repo is public, but whether Certum treats it as "open source" is **not verified**: ask Certum before buying.
- "If Certum finds the certificate is used to sign commercially distributed software, the certificate will be revoked" (same page, paraphrased by the fetch). A noncommercial license fits that condition.
- The certificate's own text says "Open Source Developer". Ticket #4 already notes that the project should not call itself open source under a non-OSI license, so that wording in the certificate would clash with the project's own wording.

### 1.4 Azure Artifact Signing (formerly Trusted Signing)

- Eligibility: "Public Trust certificates are available to organizations in the United States, Canada, the European Union, the United Kingdom, Australia, New Zealand, Japan, South Korea, Singapore, Switzerland, Norway, and Israel. Individual developers must be located in the United States or Canada." ([Quickstart](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart), updated 2026-11-20). **An individual in Brazil is not eligible, and a Brazilian company isn't either.** Brazil South is a supported Azure *region* for the resources, which says nothing about eligibility. The older [Code signing options](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options) page lists only the US, Canada, the EU and the UK for organizations.
- Price: Basic USD 9.99/month (5,000 signatures), Premium USD 99.99/month, overage USD 0.005 per signature (Azure Retail Prices API, `serviceName eq 'Trusted Signing'`, [prices.azure.com](https://prices.azure.com/api/retail/prices); the [pricing page](https://azure.microsoft.com/en-us/pricing/details/artifact-signing/) rendered placeholders when fetched). It needs a paid Azure subscription; free and trial subscriptions are refused ([FAQ](https://learn.microsoft.com/en-us/azure/artifact-signing/faq), updated 2026-11-20).
- Identity: individuals go through Microsoft Entra Verified ID via AU10TIX with a government ID, a selfie and an address document. The name and address on the Azure billing account must match ([Quickstart](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart)).
- It issues no EV certificates, and "There's no plan to issue EV certificates in the future" ([FAQ](https://learn.microsoft.com/en-us/azure/artifact-signing/faq)). Reputation: "SmartScreen reputation builds up automatically" (same page).

### 1.5 SignPath Foundation

- License: "an OSI-approved Open Source license without commercial dual-licensing for all components", and "may not contain any proprietary, non open-source component" ([signpath.org/terms](https://signpath.org/terms); the page is marked draft). **PolyForm Noncommercial does not qualify.** GPL-3.0 or MIT would, assuming the third-party pieces are OSI-licensed too (FFmpeg GPL, MediaMTX MIT; for #8).
- Other conditions: the project must be actively maintained and already released; "Binary artifacts must be built from source code in a verifiable way" in automated CI; repository access needs MFA; "Every release needs manual approval for signing" (same page).
- Publisher: "SignPath Foundation is the publisher of the OSS project". The certificate is SignPath Foundation's, so SmartScreen shows that name and reputation builds on SignPath's certificate, not Rafael's. The project's code signing policy must credit SignPath (same page).
- Microsoft points open-source projects there too, describing it as "OV-level certificate signing through a managed pipeline" ([Code signing options](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options)).

### 1.6 Microsoft Store signing

- "If you publish your app as an MSIX package through the Microsoft Store, code signing is free and handled for you automatically: Microsoft re-signs the package after certification." For a Store MSI/EXE, "you are responsible for Authenticode signing your installer" with a certificate chaining to the Microsoft Trusted Root Program ([Code signing options](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options)).
- MSIX also brings "Free Microsoft code signing and CDN hosting". MSI/EXE installers must be hosted by the developer, signed, offline, silent, and served from a versioned URL that never changes ([MSI/EXE package requirements](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msi/app-package-requirements)).
- Self-signed certificates (like the Mac app's, live6ix ADR 0012) don't help on Windows: "Same behavior as no signature" ([SmartScreen reputation](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)).

## 2. SmartScreen, Smart App Control and Defender

### 2.1 What each kind of exe gets

From [SmartScreen reputation for Windows app developers](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation) (updated 2026-08-17):

- No signature: "'Windows protected your PC'; User must choose 'Run anyway' before the app can run. Enterprise policy can prevent continuation entirely."
- OV or EV: "Warning: app flagged as unrecognized until reputation accumulates; verified publisher name is displayed."
- Store: "No warning."
- The EV change, first-party: "EV certificates no longer bypass SmartScreen. Years ago, signing files with an Extended Validation (EV) code signing certificate would result in positive SmartScreen reputation by default, but this behavior no longer exists." The [Code signing options](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options) page dates it: "That behavior was removed in 2024."

### 2.2 How reputation builds

- Two signals: publisher (certificate) reputation and file hash reputation. "When a file is not signed, SmartScreen reputation must build for each new version of your files, starting with zero reputation. Reputation cannot transfer from previous versions unless both were signed using the same publisher identity." ([SmartScreen reputation](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation))
- "There is no exact threshold, but it can take several weeks and hundreds of clean installs from a wide audience." Signed releases can inherit the certificate's reputation, so later versions may skip the prompt. Changing certificates "affects the publisher trust signal" (same page). The yearly renewal forced by the 460-day cap (1.1) may count as a change; how SmartScreen links renewed certificates is **not verified**.
- Submitting files: "There is no need (or mechanism) to manually submit a file for SmartScreen reputation review for consumer endpoints." The [WDSI file submission](https://www.microsoft.com/en-us/wdsi/filesubmission) portal is for Defender detections. It needs a sign-in, and a developer disputes a detection by submitting "as a software developer" ([Submit files for analysis](https://learn.microsoft.com/en-us/defender-xdr/submission-guide)).

### 2.3 Smart App Control: the hard block

- "If the app intelligence service is unable to make a prediction, then Smart App Control will still allow an app to run if it is signed with a certificate issued by a certificate authority (CA) within the Trusted Root Program. Malware, Potentially Unwanted Apps (PUA), and unknown, unsigned code are blocked by default." ([Smart App Control](https://learn.microsoft.com/en-us/windows/apps/develop/smart-app-control/overview), dated 2026-09-30)
- "There is currently no way to bypass Smart App Control protection for individual apps." The user can only turn the whole feature off ([support.microsoft.com](https://support.microsoft.com/en-us/topic/what-is-smart-app-control-285ea03d-fa88-4d56-882e-6698afdb7003)).
- "Smart App Control signature checks apply to all executable files, not just those downloaded from the Internet" ([SmartScreen reputation](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)). For live6ix-local this means **ffmpeg.exe and mediamtx.exe written to `%LOCALAPPDATA%` must each carry a trusted signature too**, not just the outer exe. An Authenticode signature lives inside the PE file, so a payload signed before it's embedded and compressed is still signed after unpacking, since the bytes are identical. Whether SignPath or a CA's terms allow signing third-party binaries (MediaMTX's upstream exe) under one's own name: **not verified**. SignPath requires building from source (1.5).
- What share of consumer PCs has Smart App Control in enforcement mode: **not verified** (no first-party figure found). It starts in evaluation mode and turns itself off for some users (same page).

### 2.4 Defender and exes that embed and unpack other exes

- Microsoft's malware taxonomy defines a **Dropper** as malware that "installs other malware files onto your device... The dropped files are typically embedded in the dropper itself", and PUA categories include **Evasion software** and **Bundling software** ([How Microsoft identifies malware and PUA](https://learn.microsoft.com/en-us/defender-xdr/criteria), dated 2026-01-29). A legitimate self-unpacking exe has the same shape on disk, which is why behavior sandboxes flag it. live6ix already meets this: the note `infra/virustotal.ps1` posts on its VirusTotal report explains why "the sandboxes' behaviour verdicts flag the exe" (unpacks FFmpeg and MediaMTX to `%LOCALAPPDATA%\screen-share\`, asks for admin rights, registers raw input via winit).
- Signing doesn't cure a Defender detection, and Microsoft warns that signing anything that behaves like PUA can give the certificate **negative** reputation ([SmartScreen reputation](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)).
- A false positive is disputed through [WDSI as a software developer](https://www.microsoft.com/wdsi/filesubmission). Prevalent files and enterprise (SAID) submitters get priority ([Submit files for analysis](https://learn.microsoft.com/en-us/defender-xdr/submission-guide)), so a small project waits longer.
- Ways to lower the risk, none verified by measurement here: ship the helper exes as plain files next to the main exe (installer, zip or MSIX) instead of unpacking them at runtime, and sign each one.

## 3. Distribution

### 3.1 GitHub Releases

- Limits: "Each file included in a release must be under 2 GiB", up to 1000 assets per release, and "There is no limit on the total size of a release, nor bandwidth usage" ([About releases](https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases)). The live6ix exe (241 MB, 82 MB with zstd) fits easily.
- The Acceptable Use Policies section 9 still lets GitHub "throttle your file hosting" for use "significantly excessive" compared with similar features ([AUP](https://docs.github.com/en/site-policy/acceptable-use-policies/github-acceptable-use-policies)). Nothing found forbids distributing binaries through Releases.
- Stable download link: `https://github.com/<owner>/<repo>/releases/latest/download/<asset>` ([Linking to releases](https://docs.github.com/en/repositories/releasing-projects-on-github/linking-to-releases)).
- Immutable releases: once published, "Release assets cannot be modified or deleted" and the tag can't move. Publishing creates a release attestation ([Immutable releases](https://docs.github.com/en/code-security/supply-chain-security/understanding-your-software-supply-chain/immutable-releases)). Whether this is available on personal public repos wasn't stated on the page: **not verified**.
- REST API for update checks: unauthenticated requests are limited to "60 requests per hour" per originating IP ([Rate limits](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api)). That's per Broadcaster, so a check at launch is fine, but a CGNAT or shared IP divides the quota. Whether `releases/latest/download/...` asset downloads count against that limit isn't documented: **not verified** (the page doesn't cover it).
- Privacy: GitHub logs "IP address, device information, session details" of service use ([General Privacy Statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement)). Users need no account, but GitHub sees who checks.

### 3.2 winget

- License: the manifest's `License` field is required but free text, and no repository policy demands an open-source license ([Manifest](https://learn.microsoft.com/en-us/windows/package-manager/package/manifest), [Repository policies](https://learn.microsoft.com/en-us/windows/package-manager/package/windows-package-manager-policies)). PolyForm is fine.
- Signing: not required by the policies. Every submission goes through Defender and several other antivirus engines, a URL reputation check and dynamic install tests. `Validation-Defender-Error` and `Binary-Validation-Error` block it, and "the application can't be added" if the AV vendor can't clear a false positive ([Submit your manifest](https://learn.microsoft.com/en-us/windows/package-manager/package/repository)).
- Format: "Portable packages are supported as of Windows Package Manager 1.3. Zip packages are supported as of Windows Package Manager 1.5" ([installer schema 1.12](https://github.com/microsoft/winget-pkgs/blob/master/doc/manifest/schema/1.12.0/installer.md)). The installer must allow a silent install, and `InstallerUrl` must be the publisher's own release location (GitHub Releases is the common case, as in the Windows Terminal example). Redirectors aren't allowed (`Validation-Indirect-URL`).
- Effect on SmartScreen: none documented. winget is a channel for technical users and doesn't help a non-technical Broadcaster who downloads from a link.

### 3.3 Scoop

- Main bucket: "a non-GUI tool", "reasonably well-known" (around 500 stars and 150 forks) ([criteria](https://github.com/ScoopInstaller/Scoop/wiki/Criteria-for-including-apps-in-the-main-bucket)). live6ix-local is a GUI app, so it doesn't qualify. Extras takes manifests that "don't fit the Main criteria" ([Extras](https://github.com/ScoopInstaller/Extras)). New packages start with an issue and need maintainer approval, and `license` must be an SPDX identifier ([Contributing](https://github.com/ScoopInstaller/.github/blob/main/.github/CONTRIBUTING.md)). `PolyForm-Noncommercial-1.0.0` is one. A personal bucket (any git repo) needs no approval.
- Like winget, it reaches technical users only.

### 3.4 Chocolatey Community Repository

- Every new version is "human reviewed prior to approval" (except trusted packages), and if binaries are embedded the maintainer must hold distribution rights ([Moderation](https://docs.chocolatey.org/en-us/community-repository/moderation/), [Create packages](https://docs.chocolatey.org/en-us/create/create-packages/)). The scanner engine and its thresholds weren't stated on those pages (**not verified** that it is VirusTotal).
- PolyForm allows noncommercial redistribution, so a Chocolatey package by Rafael himself is fine. A third-party maintainer needs the license to cover them (#4).

### 3.5 Microsoft Store

- Individual account: "The $19 registration fee is waived in the new flow", "available in nearly 200 markets", verification "using a government-issued ID and selfie", entered only through storedeveloper.microsoft.com ([Free developer registration](https://learn.microsoft.com/en-us/windows/apps/publish/whats-new-individual-developer)). Brazil isn't named, but "nearly 200 markets" almost certainly covers it (**not verified** by name).
- Formats: MSIX (signed and hosted by Microsoft) or a Win32 MSI/EXE (signed with a trusted certificate and hosted by the developer, so no saving on signing) ([MSI/EXE requirements](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msi/app-package-requirements)). A portable exe with no installer isn't a Store format.
- Elevation: "The allowElevation restricted capability enables apps developed by Microsoft partners or enterprise organizations to maintain existing desktop functionality that depends on auto-elevation... For Microsoft Store submissions, this capability is subject to approval under strict criteria." ([App capability declarations](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/app-capability-declarations)). live6ix runs elevated to give FFmpeg the REALTIME GPU class (ADR 0009). An MSIX v1 would likely drop that or need the approval.
- Not checked here: whether GPL FFmpeg terms and the Store's terms are compatible (for #8), and whether installing a free Store app needs a Microsoft account.

## 4. Updates without a server of our own

### 4.1 Options

| Option | What the App does | Signature by Rafael's own key | Source |
|---|---|---|---|
| No auto-update, "new version" notice | Fetches the latest release tag or a small asset from GitHub and shows a link | Not needed (the user downloads and SmartScreen and Smart App Control judge it) | [Rate limits](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api) |
| Signed manifest in the style of ADR 0008 | Downloads `manifest` plus signature from GitHub Releases, checks Ed25519 with the embedded public key, then the SHA-256 of the new exe | Yes, key on Rafael's machine, never on GitHub or CI | live6ix ADR 0008 |
| `self_update` crate (1.3.3, 2026-10-27) | GitHub backend; `signatures` feature "use[s] zipsign to verify `.zip` and `.tar.gz` artifacts"; `checksums` checks GitHub's digest, which is "an *integrity* check only... not a substitute for the `signatures` feature" | Yes (zipsign is Ed25519) | [README](https://github.com/jaemk/self_update), [crates.io](https://crates.io/crates/self_update) |
| Velopack | Setup.exe plus delta updates from a `releases.{channel}.json` feed (GitHub source supported); signs Setup and binaries via signtool or Artifact Signing | None found: the feed carries SHA1/SHA256 per package, and a code search of the repo found `WinVerifyTrust` only in the packaging tool, not the client (**inference from source, not docs**) | [Signing docs](https://docs.velopack.io/packaging/signing), [source](https://github.com/velopack/velopack) |
| cargo-dist / axoupdater | Polls GitHub Releases with "unauthenticated GitHub API calls"; installs via shell or PowerShell installers | None documented | [Updater docs](https://axodotdev.github.io/cargo-dist/book/installers/updater.html) |

Notes:

- The threat ADR 0008 addressed (whoever controls the host swaps the binary and its hash) carries over to GitHub as "whoever takes over Rafael's GitHub account or CI". Hash-only updaters don't defend against that. A detached Ed25519 signature made off GitHub, or `self_update` with zipsign, does. Immutable releases (3.1) stop an existing release from being altered but not a new malicious one from being published.
- Authenticode and an own Ed25519 key solve different problems. Authenticode convinces Windows (SmartScreen, Smart App Control). Ed25519 convinces the App that an update came from Rafael. With a CA certificate, the App could instead check that the new exe is Authenticode-signed by the same subject, but a pinned subject name is weaker than a pinned key, and a yearly certificate (1.1) complicates pinning.
- An auto-updated exe is a new file with a new hash, so unsigned updates start from zero SmartScreen reputation every time (2.2). An in-app replacement isn't downloaded by a browser, so it may not carry the mark of the web. Whether SmartScreen prompts then is **not verified**, but Smart App Control checks it regardless (2.3).

### 4.2 Does checking GitHub fit "public, free, anonymous infrastructure"?

Facts only, the judgment is #15's: GitHub is public and free, users need no account, and Rafael runs no server. GitHub logs the IP and device information of each request (3.1). The 60-requests-per-hour unauthenticated limit applies per IP. The download itself already comes from GitHub, so a check adds a request to a host the user has already contacted. What makes it differ from STUN: the content is controlled by Rafael's account, so the check is a channel Rafael controls, even though he doesn't host it.

## 5. Size and packaging

- live6ix's exe is 241 MB per download and per update, and 82 MB with zstd (live6ix `docs/REVISAO-DESEMPENHO-2026-10-12.md`, `docs/superpowers/specs/2026-10-14-own-ffmpeg-build-design.md`). The 2 GiB asset limit leaves plenty of room (3.1).
- Format each channel needs:

| Channel | Single portable exe | Zip | Installer (EXE/MSI) | MSIX |
|---|---|---|---|---|
| GitHub Releases link | yes | yes | yes | yes (sideload) |
| winget | yes (`portable`) | yes (nested portable) | yes, silent | yes |
| Scoop | yes | yes | not the norm | no |
| Microsoft Store | no | no | yes, signed, silent, self-hosted | yes, Microsoft-signed and hosted |

- Compression: zstd inside the exe or transport compression. live6ix chose to compress in transport (`.zst` served with `Content-Encoding`) over compressing inside the exe ("comprimir no transporte em vez de dentro do exe", review doc row 2.8). GitHub Releases serves assets as stored, so on GitHub the compression would have to be in the asset: a zip, a compressed installer, or zstd inside the exe.
- First-run unpacking: that's the dropper pattern (2.4), and each unpacked exe goes through Smart App Control (2.3). An installer, zip or MSIX puts the helper exes on disk as ordinary signed files, which is the more usual shape for antivirus engines (**not measured**).
- Whether a single file or an installer is "the norm" for consumer apps: no first-party source states a norm. The table above shows which channels require what.

## Implications for tickets #15 and #4

For #15 (packaging, signing, updates):

- If a "Windows protected your PC" screen must not appear even on the first download, only the Store (MSIX) achieves that, and it means MSIX packaging, no runtime unpacking, Store review of `allowElevation` or dropping elevation, and a #8 answer on GPL FFmpeg in the Store.
- If a signed download from GitHub is enough, the cheapest candidates are Certum Open Source (EUR 49/yr, eligibility to confirm with Certum for a non-OSI project), then Certum Standard or SSL.com IV (about EUR 170 to 210, or USD 130 plus cloud or token). The first weeks still show a SmartScreen prompt, now with a publisher name. Azure Artifact Signing isn't available from Brazil whatever the license.
- Staying unsigned means a SmartScreen prompt on every release and a hard block on Smart App Control devices. That's the main risk for a non-technical Broadcaster.
- Whatever signs the main exe must also sign ffmpeg.exe and mediamtx.exe (Smart App Control). MediaMTX's upstream binary may need to be rebuilt from source to be signed under a program like SignPath.
- Runtime unpacking versus shipping files on disk (installer, zip, MSIX) also bears on Defender false positives and on winget's AV gate.
- Update choices: none, a notice, or a signed update. Only `self_update` with zipsign or a custom ADR-0008-style check gives a signature by Rafael's own key. Velopack and axoupdater trust whatever GitHub serves.
- Open points: whether GitHub update checks count as acceptable "public, free, anonymous" use (GitHub sees IPs; 60/h per IP), and whether immutable releases are on for this repo.

For #4 (license):

- The provisional PolyForm Noncommercial costs: SignPath Foundation's free signing (explicitly OSI-only), clear eligibility for Certum's open-source certificate, and a certificate stating "Open Source Developer" for a project that shouldn't call itself open source.
- It doesn't cost winget, Scoop (SPDX id exists), Chocolatey (Rafael as maintainer), the Microsoft Store, or any paid certificate.
- GPL-3.0 or MIT would make free signing possible through SignPath (publisher shown as "SignPath Foundation", CI-verified builds, manual approval of each release) and would remove the doubt over Certum. It would not make Azure Artifact Signing available.

## Not verified

- Whether Certum accepts a source-available (non-OSI) project for its Open Source certificate.
- Whether CAs accept a Brazilian ID, utility bill and phone callback without trouble, and whether a MEI could hold an EV certificate.
- How SmartScreen treats a renewed certificate (yearly under the 460-day cap) for reputation.
- What share of consumer Windows 11 PCs runs Smart App Control in enforcement mode.
- Whether `releases/latest/download/...` downloads count against GitHub's API rate limit, and whether immutable releases are available on personal public repos.
- Whether Velopack's client checks any signature beyond the feed's hashes (inferred from a code search only).
- Whether signing a third-party binary (upstream MediaMTX) under one's own certificate is allowed by CA terms.
- Whether GPL FFmpeg can ship through the Microsoft Store, and whether Brazil is among the Store's "nearly 200 markets" by name.
