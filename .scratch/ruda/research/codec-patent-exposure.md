# Research: patent exposure of calling OS H.264 and HEVC codecs

Ticket: [Research patent exposure of calling OS H.264 and HEVC codecs](https://github.com/joaotonaco/ruda/issues/27). Researched 2026-12-05. Facts only; no product decision is made here.

**Not legal advice.** This collects what pool administrators, OS vendors and comparable projects publish, and marks where the published material stops answering the question. Anything marked **(derived)** is my reading of the sources, not a statement by them. Open legal questions are collected at the end.

Question: what patent and licensing exposure does Rudá take on by calling only OS- and driver-provided H.264 and HEVC codecs (VideoToolbox, Media Foundation, GPU vendor MFTs) and shipping no codec code? Does driving `ID3D11VideoDecoder` directly change the answer?

Builds on [media-codecs.md](media-codecs.md) §4 (fee tables, OpenH264 binary terms, AV1/Opus); those are not repeated here.

## Sources checked

| Item | Version / date | Source |
|---|---|---|
| Via LA AVC/H.264 programme page (fees, FAQ, licensee list) | fetched 2026-12-05 | [via-la.com AVC/H.264](https://www.via-la.com/licensing-programs/avc-h-264/) |
| MPEG LA "Summary of AVC/H.264 License Terms" | archived 2014-08-17 | [Wayback copy](http://web.archive.org/web/20140817145710/http://www.mpegla.com/main/programs/AVC/Documents/AVC_TermsSummary.pdf) |
| Access Advance HEVC Advance Program Overview | July 2026 | [PDF](https://accessadvance.com/wp-content/uploads/2025/07/HEVC-Advance-Program-Overview-July-2026.pdf) |
| Access Advance FAQ, "What and whom do we license", licensee list | fetched 2026-12-05 | [FAQ](https://accessadvance.com/faq/), [what/whom](https://accessadvance.com/?p=184), [licensees](https://accessadvance.com/hevc-advance-patent-pool-licensees/) |
| macOS Software License Agreement | macOS 27.0.1 (26A434), local copy | `/System/Library/CoreServices/Setup Assistant.app/Contents/Resources/en.lproj/OSXSoftwareLicense.html` |
| Microsoft product notices | fetched 2026-12-05 | [microsoft.com/licensing/terms/product/Notices](https://www.microsoft.com/licensing/terms/product/Notices) |
| Microsoft Media Foundation codec docs | fetched 2026-12-05 | [H.265 decoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-265---hevc-video-decoder), [H.265 encoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-265---hevc-video-encoder), [H.264 encoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-264-video-encoder), [D3D11 decoding](https://learn.microsoft.com/en-us/windows/win32/medfound/supporting-direct3d-11-video-decoding-in-media-foundation) |

## 1. What the pools license, and to whom

### H.264 / AVC (Via LA, formerly MPEG LA)

- **The licensed unit is an encoder or decoder.** "Decoder, encoder or product consisting of one decoder and one encoder = 'unit'" ([Via LA AVC](https://www.via-la.com/licensing-programs/avc-h-264/)). Royalties: first 100,000 units/year $0 (one legal entity per affiliated group), then $0.20, then $0.10 above 5M; enterprise cap $9.75M/year from 2017.
- **OS-bundled codecs are a separate licence category, paid by the OS vendor.** The fee table has two parallel categories: products sold to end users/OEMs for PCs "except for products that are part of a personal computer's operating system", and "Products incorporated into a personal computer's operating system at the time of sale" ([Via LA AVC](https://www.via-la.com/licensing-programs/avc-h-264/)). The MPEG LA summary says for the OS category "a Legal Entity may pay for its customers" (licence §2.6, §3.1.6) ([summary p.2–3](http://web.archive.org/web/20140817145710/http://www.mpegla.com/main/programs/AVC/Documents/AVC_TermsSummary.pdf)).
- **Field of use for end users.** The codec licence grants "the right of End Users to use them for personal and consumer (including internal business) purposes without remuneration but not for other uses" ([Via LA AVC](https://www.via-la.com/licensing-programs/avc-h-264/)).
- **Free internet video.** The old summary: "Internet Broadcast AVC Video" (delivered over the internet, end user does not pay) has "no royalty for the life of the License" (§3.1.5) ([summary p.4](http://web.archive.org/web/20140817145710/http://www.mpegla.com/main/programs/AVC/Documents/AVC_TermsSummary.pdf)). The current page has replaced that with a 2026 "AVC Streaming License Fees" table for branded services (OTT, FAST, social media, cloud gaming, cable/satellite, OTA), smallest tier "Small/nascent" $100K ([Via LA AVC](https://www.via-la.com/licensing-programs/avc-h-264/)). A free P2P app with no service is in none of those categories **(derived)**.
- **The pool is optional and not complete.** FAQ: "It is up to each user to determine its own licensing needs"; users may negotiate with patent holders directly; "no assurance is or can be made that the License includes every essential patent" ([Via LA AVC FAQ tab](https://www.via-la.com/licensing-programs/avc-h-264/)). "The actual License agreement provides the only definitive and reliable statement of license terms" (same page). The licence itself is not public.
- **No published FAQ answer** covers "application that calls the OS codec". The only pool text on the subject is the OS category above (OS vendor pays for its customers).

### HEVC (Access Advance; Via LA's HEVC/VVC pool moved to Access Advance on 2025-12-15, see [media-codecs.md](media-codecs.md) §4)

- **Licensee = whoever sells a product that incorporates a decoder/encoder.** "Parties that Sell substantially completed devices or software (i.e., ready for sale to an End User), which items incorporate one or more HEVC Decoders and/or HEVC Encoders" ([Program Overview July 2026, p.11](https://accessadvance.com/wp-content/uploads/2025/07/HEVC-Advance-Program-Overview-July-2026.pdf)). Primary focus is "parties selling Branded products to End Users" and "OEM's and other parties that customarily handle licensing obligations for their customers" (same, footnote), but Access Advance "reserves the right to seek licenses from any party infringing".
- **One royalty per device/software copy at First Sale**, with the device's highest rate; royalties are also due for "HEVC Software Sold separately from a device" ([overview p.7](https://accessadvance.com/wp-content/uploads/2025/07/HEVC-Advance-Program-Overview-July-2026.pdf), [what/whom](https://accessadvance.com/?p=184)). "All HEVC Software" $1.00 (Region 1) / $0.50 (Region 2); $25,000 annual enterprise credit ([overview p.16, rate table](https://accessadvance.com/wp-content/uploads/2025/07/HEVC-Advance-Program-Overview-July-2026.pdf)).
- **Free downloadable software: case by case.** FAQ: "In general, HEVC software downloaded by users requires a license. However, there are some situations wherein a license is not needed. We suggest that you Contact Us…" ([FAQ](https://accessadvance.com/faq/)).
- **2016 software waiver (secondary source, status unknown).** In Nov 2016 HEVC Advance announced no royalty for application-layer software downloaded after a device's first sale; trade coverage says software that relies on an existing hardware decoder carries no royalty, and OS updates, drivers, libraries and firmware were excluded ([Streaming Media, 2016-11-22](https://www.streamingmedia.com/Articles/News/Online-Video-News/HEVC-Advance-Makes-Some-Software-Royalty-Free-114938.aspx)). The July 2026 overview does not repeat this; it only notes caps exclude "certain types of HEVC Software". Not confirmed against current licence text.
- **Transmission is not licensed by HEVC Advance.** "We do NOT license/seek royalties for … The Transmission of HEVC Content by non-physical means (e.g., … streaming, download, or via the internet)" ([overview p.8](https://accessadvance.com/wp-content/uploads/2025/07/HEVC-Advance-Program-Overview-July-2026.pdf)). Streaming is a separate Access Advance pool (VDP: HEVC, VVC, AV1, VP9) covering "any branded offering (e.g., a service or website) through which video … is transmitted over the Internet for viewing" ([FAQ](https://accessadvance.com/faq/)). Whether a serverless P2P app is a "branded offering" is not addressed **(open)**.
- **Coverage:** "over 23,000 patents, representing over 75% of all HEVC patents" ([FAQ](https://accessadvance.com/faq/)), so some HEVC SEPs sit outside the pool.

### Who is licensed (licensee pages, fetched 2026-12-05)

| Company | Via LA AVC licensee | HEVC Advance licensee |
|---|---|---|
| Apple Inc. | yes | yes |
| Microsoft Corporation | yes | yes |
| Google LLC | yes | yes |
| NVIDIA Corporation | yes | yes |
| Valve Corporation (Steam Link / Remote Play) | yes | yes |
| Intel, AMD | not found by name | not found by name |
| Mozilla, Zoom, Parsec/Unity, OBS, Moonlight, RustDesk | not found | not found |

Sources: [Via LA AVC licensees](https://www.via-la.com/licensing-programs/avc-h-264/), [HEVC Advance licensees](https://accessadvance.com/hevc-advance-patent-pool-licensees/). Absence by name is not proof of no licence (affiliates, bilateral licences, OEM coverage).

## 2. What the OS licences say

### Apple (macOS 27 SLA)

- **H.264 notice (§D):** "To the extent that the Apple Software contains AVC encoding and/or decoding functionality, commercial use of H.264/AVC requires additional licensing"; the AVC functionality is "licensed herein only for the personal and non-commercial use of a consumer" to encode, and to decode consumer-made or licensed-provider video. Also MPEG-4 Visual/Systems notices (§C). (Local SLA file listed above.)
- **No HEVC notice** in the macOS SLA. Apple is an HEVC Advance licensee (table above).
- The notice addresses the end user, not an app that calls VideoToolbox. Nothing in the SLA requires or offers a separate licence for third-party apps.

### Microsoft (Windows)

- **Product notices** ([Notices](https://www.microsoft.com/licensing/terms/product/Notices)): H.264/AVC and VC-1 "licensed … for the personal and non-commercial use of a consumer … No license is granted or shall be implied for any other use." H.265: "Depending on how you obtained the software, this product may be licensed under the HEVC Advance Patent Portfolio." Same addressee as Apple's: the end user.
- **H.264 MF encoder/decoder are inbox** (`Mfh264enc.dll`, Windows 7+) ([H.264 encoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-264-video-encoder), [H.264 decoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-264-video-decoder)). A certified vendor hardware encoder "will generally be used instead of the inbox system encoder" (same encoder page).
- **HEVC MF decoder ships as `hevcdecoder.dll` / `hevcdecoder_store.dll`; encoder `Mfh265enc.dll`** (Windows 10+) ([decoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-265---hevc-video-decoder), [encoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-265---hevc-video-encoder)). The "store" DLL is the Microsoft Store **HEVC Video Extensions**, $0.99 ([Store listing](https://apps.microsoft.com/detail/9nmzlz57r3t7)), which also "let you encode HEVC content on devices that don't have a hardware-based video encoder". Mozilla's reading: HEVC is not preinstalled on Windows 10 1709+ and Windows 11 before 22H2 ([bug 1963910](https://bugzilla.mozilla.org/show_bug.cgi?id=1963910)).
- **N editions** ship without "media-related technologies" until the Media Feature Pack is installed ([Microsoft Support](https://support.microsoft.com/en-us/topic/media-feature-pack-list-for-windows-n-editions-c1c6fffa-d052-8338-7a79-a4bb980a700a)).
- **(derived)** On Windows the HEVC licence payment for the MF path is visible: the user (Store purchase) or the OEM/OS pays. GPU vendor MFTs ship inside the driver package, licensed (or not) by the GPU vendor/OEM.

## 3. What comparable projects do or say

- **Firefox: relies on OS codecs explicitly to avoid patents.** MDN: "Firefox support for AVC is dependent upon the operating system's built-in or preinstalled codecs for AVC and its container in order to avoid patent concerns." HEVC: Windows from Firefox 134 via hardware, or software only if "the user must pay for and install an extension"; macOS from 136 ([MDN video codecs](https://developer.mozilla.org/en-US/docs/Web/Media/Guides/Formats/Video_codecs)). Mozilla engineer: "Firefox relies on the HEVC Video Extensions via the Windows Media Foundation" ([bug 1963910](https://bugzilla.mozilla.org/show_bug.cgi?id=1963910)). Mozilla is not on either licensee list. For WebRTC H.264 Firefox uses Cisco's OpenH264 binary ([media-codecs.md](media-codecs.md) §4).
- **Chromium/Chrome: HEVC only when the platform provides it.** WebRTC H.265 intent (Chromium 136): encoding "is only available if the user's device and operating system provide the necessary capabilities as we will not provide a software implementation"; a Google reply: "only for when the client has hardware support for the codec, so the licensing implications are mitigated" ([blink-dev intent](https://groups.google.com/a/chromium.org/g/blink-dev/c/3h8lL8a377c)). Chrome 107+ decodes HEVC via VideoToolbox on macOS and via **D3D11VideoDecoder (D3D11VA) on Windows, needing no extension**, while Edge/Firefox use the MFT path that needs HEVC Video Extensions ([StaZhu/enable-chromium-hevc-hardware-decoding](https://github.com/StaZhu/enable-chromium-hevc-hardware-decoding), maintained by a Chromium HEVC contributor). Open-source Chromium builds gate this behind `proprietary_codecs`. Google is a licensee of both pools.
- **Linux distros: exposure sits with whoever ships the codec code.** In Sept 2022 Fedora disabled Mesa's VA-API H.264/HEVC/VC-1 over legal concerns; FreeDesktop's Flatpak runtime moved AMD H.264/HEVC driver plugins into a separate `GL.default//…-extra` extension "due to patent concerns", per Moonlight's maintainer ([moonlight-qt #911](https://github.com/moonlight-stream/moonlight-qt/issues/911)). Fedora list archive was behind bot protection; the Fedora rationale reached me only via secondary coverage ([Phoronix forum](https://www.phoronix.com/forums/forum/software/distributions/1348601-fedora-linux-disabling-mesa-s-h-264-h-265-vc1-va-api-support-over-legal-concerns)). The relevance **(derived)**: the action was taken by the party distributing the driver, not by apps calling VA-API.
- **OBS, Moonlight, Sunshine, RustDesk:** no patent or licensing statement found in repo code search or issue search (`gh search code/issues "patent"`, 2026-12-05). None is on either licensee list. They ship FFmpeg/x264 software codecs (more exposure than Rudá's OS-only plan), plus hardware encoder/decoder paths.
- **Parsec:** no public statement found; not on either licensee list by name.
- **Valve** (Steam Link / Remote Play, the closest commercial analogue) is a licensee of both pools.

## 4. Applying it to Rudá **(derived unless cited)**

- **OS/driver codec path (VideoToolbox, MF inbox, vendor MFTs).** Rudá incorporates no encoder or decoder in what it distributes, which is the trigger both pools publish (AVC "unit" = encoder/decoder; HEVC "items incorporate one or more HEVC Decoders and/or HEVC Encoders"). The pools' published model puts the royalty on the OS vendor, OEM or GPU vendor, and Apple, Microsoft and NVIDIA are licensees. This is the same position Firefox takes for H.264 and HEVC and Chrome takes for HEVC.
- **Residual exposure that the pool material does not close:**
  - Patents outside the pools (Via LA: no assurance of completeness; Access Advance: ~75% of HEVC patents). A non-pool holder could assert against anyone practising the standard.
  - Field-of-use notices in macOS/Windows limit AVC use to "personal and non-commercial use of a consumer"; Rudá users sharing screens at work may be outside the end-user grant. The Via LA codec grant text says "personal and consumer (including internal business) purposes". That limit binds the user's use, not Rudá's distribution; how it applies to a free app is unclear.
  - Intel and AMD are not named on either licensee list; their encoders/decoders may be covered through OEMs, which is opaque to Rudá.
  - Streaming licences (Via LA 2026 streaming tiers, Access Advance VDP) target branded services; Rudá runs no service and charges nothing. Not addressed by either administrator.
- **Driving `ID3D11VideoDecoder` directly changes the shape of the question.** With D3D11/DXVA decoding the application is the "software decoder": it creates the decoder, allocates reference-frame surfaces, fills and submits the decoder buffers, and the driver's "decoder device … performs accelerated decoding operations" ([D3D11 decoding in MF](https://learn.microsoft.com/en-us/windows/win32/medfound/supporting-direct3d-11-video-decoding-in-media-foundation)). The host side therefore implements part of the standard's decoding process (bitstream parsing, parameter-set and slice-header handling, reference picture management) in Rudá's own code **(derived from the DXVA split)**. Rudá would then distribute software that arguably "incorporates" part of an HEVC/H.264 decoder, and on Windows it would bypass the $0.99 HEVC Video Extensions purchase that is the visible licence payment on the MF path. Chrome does exactly this, but Google is a licensee of both pools; Firefox, not a licensee, uses the MFT path. Whether the GPU vendor's licensed hardware exhausts patent rights for the host-side part is a legal question (US exhaustion: *Quanta v. LG*, [553 U.S. 617 (2008)](https://supreme.justia.com/cases/federal/us/553/617/)), not answerable from published sources.
- **Free distribution does not by itself remove licence need**: Access Advance says free downloadable HEVC software "in general" needs a licence (FAQ). Via LA's $0 tier for the first 100,000 units applies only to a licensee, which means signing and reporting.

## Open legal questions

1. Does an app that only calls an OS- or driver-provided codec need its own pool licence? Neither pool's public FAQ says; Via LA's licence text is not public, and Access Advance says to contact them. A written answer from each administrator would settle the pool side only.
2. Is the 2016 HEVC Advance post-first-sale software waiver still in the current licence, and does "uses hardware decoder" cover OS/driver-provided decoders?
3. Does host-side DXVA/D3D11 decode code (parsing, DPB management) practise SEP claims on its own, and do licensed GPU sales exhaust those claims for a separately distributed app (exhaustion doctrine, *Quanta*)?
4. Do the "personal and non-commercial" AVC notices in the macOS and Windows licences restrict work use of Rudá in a way that creates exposure for Rudá rather than for users?
5. Does a serverless P2P screen-sharing app fall under any streaming licence (Via LA 2026 streaming tiers, Access Advance VDP "branded offering")?
6. Exposure to SEP holders outside both pools, and jurisdiction: patent coverage is per country (Access Advance owes no royalty where no essential patent is in force in the country of manufacture or sale, [FAQ](https://accessadvance.com/faq/); Region 1 vs Region 2 rates).

## Not checked

- Full Via LA AVC and Access Advance licence agreements (available on request only).
- Apple Developer Program terms (Rudá ships outside the App Store).
- Intel/AMD driver EULAs for their MFTs.
- Whether OBS, Moonlight, Sunshine or Parsec hold bilateral licences.
